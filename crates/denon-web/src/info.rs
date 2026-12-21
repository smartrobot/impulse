//! `/ajax/info/get_config` and `/ajax/globals/get_config` read-only models.

use crate::xml;
use serde::{Deserialize, Serialize};

/// Basic status from `/ajax/info/get_config?type=1`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemInfo {
    pub source: String,
    pub signal: String,
    pub sound: String,
}

impl SystemInfo {
    pub fn parse(raw: &str) -> Result<Self, String> {
        Ok(Self {
            source: xml::tag_text(raw, "Source").unwrap_or_default(),
            signal: xml::tag_text(raw, "Signal").unwrap_or_default(),
            sound: xml::tag_text(raw, "Sound").unwrap_or_default(),
        })
    }
}

/// Active audio telemetry from `/ajax/info/get_config?type=2`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AudioSignalInfo {
    /// Raw volume integer reported by Denon (`350` = `-45.0 dB` when `volume_scale == 1` or `35.0` on 0..98 scale).
    pub volume_raw: Option<i32>,
    pub volume_scale: Option<u32>,
    pub bluetooth_transmitter: bool,
}

impl AudioSignalInfo {
    pub fn parse(raw: &str) -> Result<Self, String> {
        let volume_raw = xml::tag_text(raw, "Volume").and_then(|v| v.parse().ok());
        let volume_scale = xml::tag_text(raw, "VolumeScale").and_then(|v| v.parse().ok());
        let bluetooth_transmitter = xml::tag_text(raw, "BluetoothTransmitter").is_some_and(|v| v == "1");
        Ok(Self { volume_raw, volume_scale, bluetooth_transmitter })
    }
}

/// Brand (`globals?type=1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Brand {
    Denon,
    Marantz,
    Unknown(u32),
}

impl Brand {
    pub fn from_wire(s: &str) -> Self {
        match s.trim() {
            "1" => Self::Denon,
            "2" => Self::Marantz,
            other => Self::Unknown(other.parse().unwrap_or(0)),
        }
    }
}
