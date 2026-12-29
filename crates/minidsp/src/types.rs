//! Wire types and hardware profiles for the `minidsp-rs` HTTP JSON API (`:5380`).
//!
//! Matches the schema served by `GET /devices`, `GET /devices/{i}`, and
//! `POST /devices/{i}/config` (`GET /devices/{i}/config/post.schema`).

use serde::{Deserialize, Serialize};

pub const DEFAULT_PORT: u16 = 5380;

/// Hardware / firmware version metadata returned by `GET /devices`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
pub struct DeviceVersion {
    pub hw_id: u32,
    pub fw_major: u32,
    pub fw_minor: u32,
    pub dsp_version: u32,
    pub serial: u64,
}

/// One device entry returned by `GET /devices`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
pub struct DeviceSummary {
    pub url: String,
    pub version: DeviceVersion,
    pub product_name: String,
}

/// Global master status returned inside `GET /devices/{i}` and accepted by `POST /devices/{i}/config`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ts_rs::TS)]
pub struct MasterStatus {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volume: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mute: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dirac: Option<bool>,
}

/// Live device status returned by `GET /devices/{i}`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ts_rs::TS)]
pub struct DeviceStatus {
    pub master: MasterStatus,
    #[serde(default)]
    pub input_levels: Vec<f32>,
    #[serde(default)]
    pub output_levels: Vec<f32>,
}

/// Biquad coefficients in MiniDSP sign convention (`a1`, `a2` negated vs RBJ).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ts_rs::TS)]
pub struct Biquad {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index: Option<u16>,
    pub b0: f32,
    pub b1: f32,
    pub b2: f32,
    pub a1: f32,
    pub a2: f32,
}

impl Biquad {
    pub fn bypass(index: Option<u16>) -> Self {
        Self { index, b0: 1.0, b1: 0.0, b2: 0.0, a1: 0.0, a2: 0.0 }
    }
}

/// One PEQ filter band update (`outputs[*].peq` or `inputs[*].peq`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ts_rs::TS)]
pub struct PeqUpdate {
    pub index: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bypass: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coeff: Option<Biquad>,
}

/// One crossover block update (`outputs[*].crossover`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ts_rs::TS)]
pub struct CrossoverUpdate {
    pub index: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bypass: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub coeff: Vec<Biquad>,
}

/// Compressor/limiter settings (`outputs[*].compressor`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ts_rs::TS)]
pub struct CompressorUpdate {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bypass: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub threshold: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ratio: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attack: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release: Option<f32>,
}

/// FIR filter settings (`outputs[*].fir`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ts_rs::TS)]
pub struct FirUpdate {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bypass: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coefficients: Option<Vec<f32>>,
}

/// Time delay matching `minidsp-rs`'s `Duration { secs, nanos }`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
pub struct WireDuration {
    pub secs: u64,
    pub nanos: u32,
}

impl WireDuration {
    /// Convert milliseconds (`>= 0.0`) into `{ secs, nanos }`.
    pub fn from_millis_f64(ms: f64) -> Self {
        let clamped = ms.max(0.0);
        let total_nanos = (clamped * 1_000_000.0).round() as u128;
        Self {
            secs: (total_nanos / 1_000_000_000) as u64,
            nanos: (total_nanos % 1_000_000_000) as u32,
        }
    }

    pub fn as_millis_f64(self) -> f64 {
        (self.secs as f64) * 1000.0 + (self.nanos as f64) / 1_000_000.0
    }
}

/// One routing-matrix crosspoint (`inputs[*].routing[*]`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ts_rs::TS)]
pub struct RoutingEntry {
    pub index: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gain: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mute: Option<bool>,
}

/// Partial update for one input channel.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ts_rs::TS)]
pub struct InputUpdate {
    pub index: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gain: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mute: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub peq: Vec<PeqUpdate>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub routing: Vec<RoutingEntry>,
}

/// Partial update for one output channel.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ts_rs::TS)]
pub struct OutputUpdate {
    pub index: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gain: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mute: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invert: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delay: Option<WireDuration>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub peq: Vec<PeqUpdate>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub crossover: Vec<CrossoverUpdate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compressor: Option<CompressorUpdate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fir: Option<FirUpdate>,
}

/// Top-level payload accepted by `POST /devices/{i}/config`.
/// Every field is optional; omitted blocks are left untouched on the hardware.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ts_rs::TS)]
pub struct ConfigUpdate {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub master_status: Option<MasterStatus>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inputs: Vec<InputUpdate>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub outputs: Vec<OutputUpdate>,
}

/// Hardware DSP capabilities for a MiniDSP model family.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ts_rs::TS)]
pub struct DeviceProfile {
    pub model: String,
    pub inputs: usize,
    pub outputs: usize,
    /// Internal DSP sample rate in Hz (used when synthesizing biquads & FIR).
    pub dsp_rate_hz: u32,
    pub preset_count: u8,
    pub output_peq_bands: usize,
    pub output_crossover_groups: usize,
    pub max_delay_ms: f64,
    pub total_fir_taps: usize,
    pub max_fir_taps_per_output: usize,
    pub has_dirac: bool,
    /// MiniDSP 2x4 HD / Flex hardware cannot read back deep DSP blocks (PEQ/delay/compressor/crossover).
    pub supports_config_readback: bool,
}

impl DeviceProfile {
    /// Infer hardware limits from `product_name` and live meter channel counts.
    pub fn infer(product_name: &str, status: Option<&DeviceStatus>) -> Self {
        let lower = product_name.to_ascii_lowercase();
        let observed_in = status.map(|s| s.input_levels.len()).filter(|&n| n > 0);
        let observed_out = status.map(|s| s.output_levels.len()).filter(|&n| n > 0);
        let dirac_active = status.and_then(|s| s.master.dirac).unwrap_or(false);

        if lower.contains("ddrc-24") || lower.contains("ddrc24") {
            return Self {
                model: product_name.to_string(),
                inputs: observed_in.unwrap_or(2),
                outputs: observed_out.unwrap_or(4),
                dsp_rate_hz: 48_000,
                preset_count: 4,
                output_peq_bands: 10,
                output_crossover_groups: 2,
                max_delay_ms: 80.0,
                total_fir_taps: 0,
                max_fir_taps_per_output: 0,
                has_dirac: true,
                supports_config_readback: false,
            };
        }
        if lower.contains("flex ht") || lower.contains("flexht") {
            return Self {
                model: product_name.to_string(),
                inputs: observed_in.unwrap_or(8),
                outputs: observed_out.unwrap_or(8),
                dsp_rate_hz: 48_000,
                preset_count: 4,
                output_peq_bands: 10,
                output_crossover_groups: 2,
                max_delay_ms: 80.0,
                total_fir_taps: 0,
                max_fir_taps_per_output: 0,
                has_dirac: true,
                supports_config_readback: false,
            };
        }
        if lower.contains("flex eight") || lower.contains("flex8") {
            return Self {
                model: product_name.to_string(),
                inputs: observed_in.unwrap_or(2),
                outputs: observed_out.unwrap_or(8),
                dsp_rate_hz: if dirac_active { 48_000 } else { 96_000 },
                preset_count: 4,
                output_peq_bands: 10,
                output_crossover_groups: 2,
                max_delay_ms: 80.0,
                total_fir_taps: if dirac_active { 0 } else { 4096 },
                max_fir_taps_per_output: if dirac_active { 0 } else { 2048 },
                has_dirac: dirac_active,
                supports_config_readback: false,
            };
        }
        if lower.contains("flex") || lower.contains("2x4hd") || lower.contains("2x4 hd") {
            return Self {
                model: product_name.to_string(),
                inputs: observed_in.unwrap_or(2),
                outputs: observed_out.unwrap_or(4),
                dsp_rate_hz: if dirac_active { 48_000 } else { 96_000 },
                preset_count: 4,
                output_peq_bands: 10,
                output_crossover_groups: 2,
                max_delay_ms: 80.0,
                total_fir_taps: if dirac_active { 0 } else { 4096 },
                max_fir_taps_per_output: if dirac_active { 0 } else { 2048 },
                has_dirac: dirac_active,
                supports_config_readback: false,
            };
        }

        Self {
            model: product_name.to_string(),
            inputs: observed_in.unwrap_or(2),
            outputs: observed_out.unwrap_or(4),
            dsp_rate_hz: 96_000,
            preset_count: 4,
            output_peq_bands: 10,
            output_crossover_groups: 2,
            max_delay_ms: 80.0,
            total_fir_taps: 0,
            max_fir_taps_per_output: 0,
            has_dirac: dirac_active,
            supports_config_readback: false,
        }
    }
}

/// Complete read-only probe result for one device on a `minidsp-rs` server.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ts_rs::TS)]
pub struct ProbedDevice {
    pub host: String,
    pub port: u16,
    pub device_index: usize,
    pub summary: DeviceSummary,
    pub status: DeviceStatus,
    pub profile: DeviceProfile,
}
