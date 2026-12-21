//! `manifest.json`: how a measurement set was taken.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Current manifest schema version.
pub const SCHEMA_VERSION: u32 = 1;

/// High-level purpose of a measurement set.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub enum MeasurementRole {
    /// Unclassified or legacy measurement set.
    #[default]
    Unknown,
    /// Pre-EQ capture taken with receiver EQ/delays/trims bypassed.
    Raw,
    /// Post-EQ verification capture taken with active calibration filters.
    Validation,
    /// Reference / baseline capture (e.g., anechoic, near-field, or stock EQ).
    Reference,
    /// App-generated, averaged, or user-defined measurement set.
    Custom,
}

/// Snapshot of receiver EQ and bass-management state when the measurement was taken.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ts_rs::TS)]
pub struct EqState {
    /// Active room correction system (`"off"`, `"audyssey"`, `"dirac"`, etc.).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_eq: Option<String>,
    /// Active receiver slot or speaker preset (e.g., `"Slot 2"`, `"Preset 1"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot_or_preset: Option<String>,
    /// Bass management state (`"bypassed"`, `"active"`, etc.).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bass_management: Option<String>,
    /// Capture pipeline source (`"dirac_usb"`, `"audyssey_mic"`, `"coreelec_raw"`, `"coreelec_post_eq"`, `"app"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Manifest {
    pub schema_version: u32,
    /// Free-form creation time (RFC 3339, UTC).
    pub created: String,
    /// Classification of the measurement (`raw`, `validation`, `reference`, `custom`, `unknown`).
    #[serde(default)]
    pub role: MeasurementRole,
    /// Optional human-readable label (e.g., `"Living Room 5.1 Pre-EQ"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Optional user or app notes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    /// Searchable tags (e.g., `["5.1", "umik-90deg", "slot-2"]`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    /// Receiver EQ / preset / bass-management state at capture time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eq_state: Option<EqState>,
    /// For validation runs: optional calibration ID, slot, or raw measurement ID being verified.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub validates: Option<String>,
    pub receiver: Receiver,
    pub mic: Mic,
    pub sample_rate: u32,
    pub scale: Scale,
    /// Physical master volume (`MV`) during the measurement, as the receiver
    /// writes it (e.g. "45").
    pub master_volume: Option<String>,
    /// Receiver speaker settings at measurement time: query prefix -> code ->
    /// value (e.g. "SSLEV" -> "SSLEVFL" -> "500").
    #[serde(default)]
    pub speaker_settings: BTreeMap<String, BTreeMap<String, String>>,
    pub positions: Vec<Position>,
    pub responses: Vec<ResponseMeta>,
    /// Producer-specific details (sweep parameters, capture folder, ...).
    #[serde(default)]
    pub extra: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ts_rs::TS)]
pub struct Receiver {
    pub model: Option<String>,
    pub host: Option<String>,
    pub firmware: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Mic {
    /// USB measurement mic with a per-unit calibration file.
    Umik {
        serial: Option<String>,
        /// Sensitivity factor from the cal file header (dB).
        sens_factor_db: Option<f64>,
        /// File name and SHA-256 of the calibration file, if one was used.
        cal_file: Option<String>,
        cal_file_sha256: Option<String>,
        /// Whether the cal file's correction has been applied to the stored
        /// responses (it is optional; uncorrected responses are still valid).
        correction_applied: bool,
    },
    /// The receiver's own Audyssey mic, measured by the receiver.
    Audyssey { correction_applied: bool },
}

/// What the stored amplitudes mean.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ts_rs::TS)]
pub struct Scale {
    /// Factor applied to the raw deconvolved/received response to get the
    /// stored samples; the same for every response in the set.
    pub factor: f64,
    /// How the factor was chosen (e.g. "1 / front-left reference peak").
    pub basis: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Position {
    /// 0-based position index; 0 is the main listening position.
    pub index: u32,
    pub label: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResponseMeta {
    pub position: u32,
    /// Channel code as the receiver names it (e.g. "FL", "C", "SW1").
    pub channel: String,
    /// Path of the WAV file relative to the set folder.
    pub file: String,
    pub samples: usize,
    /// Sample index of the position's shared time reference (the same
    /// instant for every channel of the position).
    pub reference_index: usize,
}

impl Manifest {
    pub fn new(receiver: Receiver, mic: Mic, sample_rate: u32, scale: Scale) -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            created: String::new(),
            role: MeasurementRole::Unknown,
            label: None,
            notes: None,
            tags: Vec::new(),
            eq_state: None,
            validates: None,
            receiver,
            mic,
            sample_rate,
            scale,
            master_volume: None,
            speaker_settings: BTreeMap::new(),
            positions: Vec::new(),
            responses: Vec::new(),
            extra: serde_json::Value::Null,
        }
    }

    /// Populate `created` with the current UTC RFC-3339 timestamp when empty.
    pub fn ensure_created_now(&mut self) {
        if self.created.trim().is_empty() {
            self.created = utc_now_rfc3339();
        }
    }

    /// Infer `role` and `eq_state` from legacy `extra` metadata when still `Unknown`.
    pub fn infer_metadata_from_extra(&mut self) {
        if self.role == MeasurementRole::Unknown
            && let Some(mode) = self.extra.get("mode").and_then(|v| v.as_str())
        {
            match mode {
                "post_eq" => self.role = MeasurementRole::Validation,
                "raw" => self.role = MeasurementRole::Raw,
                _ => {}
            }
        }
        if self.eq_state.is_none()
            && let Some(ro) = self.extra.get("receiver_readonly").and_then(|v| v.as_object())
        {
            let dirac = ro.get("dirac").and_then(|v| v.as_str()).unwrap_or("");
            let multeq = ro.get("multeq").and_then(|v| v.as_str()).unwrap_or("");
            let preset = ro.get("preset").and_then(|v| v.as_str()).map(str::to_string);
            let active_eq = if !dirac.is_empty() && !dirac.ends_with("OFF") {
                Some(dirac.to_string())
            } else if !multeq.is_empty() && !multeq.ends_with("OFF") {
                Some(multeq.to_string())
            } else {
                Some("off".to_string())
            };
            self.eq_state = Some(EqState {
                active_eq,
                slot_or_preset: preset,
                bass_management: Some(
                    if self.role == MeasurementRole::Raw { "bypassed" } else { "active" }.into(),
                ),
                source: self.extra.get("source").and_then(|v| v.as_str()).map(str::to_string),
            });
        }
    }
}

/// Format current system wall clock as RFC-3339 UTC (`YYYY-MM-DDTHH:MM:SSZ`) without external crates.
pub fn utc_now_rfc3339() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    format_unix_rfc3339(secs)
}

/// Howard Hinnant's civil-from-days algorithm for exact UTC RFC-3339 formatting.
pub fn format_unix_rfc3339(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let h = rem / 3600;
    let m = (rem % 3600) / 60;
    let s = rem % 60;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 };
    let yr = if mo <= 2 { y + 1 } else { y };
    format!("{yr:04}-{mo:02}-{d:02}T{h:02}:{m:02}:{s:02}Z")
}
