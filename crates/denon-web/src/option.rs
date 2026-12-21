//! `/ajax/option/{get_config,set_config}` typed models (Dialog Enhancer,
//! per-source Channel Level Adjust, Tone Control, Option Subwoofer, Audio Delay).

use crate::audio::{on_off_from_wire, on_off_to_wire};
use crate::speakers::{IndexedSpeaker, parse_speaker_list};
use crate::xml;
use serde::{Deserialize, Serialize};

/// Dialog Enhancer level (`option?type=2`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DialogEnhancer {
    /// `1` — Off
    Off,
    /// `2` — Low
    Low,
    /// `3` — Medium
    Medium,
    /// `4` — High
    High,
    Unknown(u32),
}

impl DialogEnhancer {
    pub fn from_wire(s: &str) -> Self {
        match s.trim() {
            "1" => Self::Off,
            "2" => Self::Low,
            "3" => Self::Medium,
            "4" => Self::High,
            other => Self::Unknown(other.parse().unwrap_or(0)),
        }
    }

    pub fn to_wire(self) -> String {
        match self {
            Self::Off => "1".into(),
            Self::Low => "2".into(),
            Self::Medium => "3".into(),
            Self::High => "4".into(),
            Self::Unknown(v) => v.to_string(),
        }
    }
}

/// Map `option?type=3` (ChannelLevel) speaker index `0..=33` to canonical code.
pub fn channel_level_speaker_code(index: u32) -> Option<&'static str> {
    Some(match index {
        0 => "C",
        1 => "SW1",
        2 => "SW2",
        3 => "FL",
        4 => "FR",
        5 => "SLA",
        6 => "SRA",
        7 => "SBL",
        8 => "SBR",
        9 => "SB",
        10 => "FWL",
        11 => "FWR",
        12 => "FHL",
        13 => "FHR",
        14 => "TFL",
        15 => "TFR",
        16 => "TML",
        17 => "TMR",
        18 => "TRL",
        19 => "TRR",
        20 => "RHL",
        21 => "RHR",
        22 => "SHL",
        23 => "SHR",
        24 => "FDL",
        25 => "FDR",
        26 => "SDL",
        27 => "SDR",
        28 => "BDL",
        29 => "BDR",
        30 => "CH",
        31 => "TS",
        32 => "SW3",
        33 => "SW4",
        _ => return None,
    })
}

/// Per-source Channel Level Adjust trims (`option?type=3`, tenths of a dB).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelLevels {
    pub speakers: Vec<IndexedSpeaker>,
}

impl ChannelLevels {
    pub fn parse(raw: &str) -> Result<Self, String> {
        let list = xml::find_tag(raw, "List").ok_or("ChannelLevel XML missing <List>")?;
        Ok(Self {
            speakers: parse_speaker_list(list.body, channel_level_speaker_code),
        })
    }

    pub fn editable(&self) -> Vec<&IndexedSpeaker> {
        self.speakers.iter().filter(|s| s.display.is_editable()).collect()
    }
}

/// Tone Control (`option?type=4`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToneConfig {
    pub enabled: bool,
    pub bass: i32,
    pub treble: i32,
}

impl ToneConfig {
    pub fn parse(raw: &str) -> Result<Self, String> {
        let enabled = xml::tag_text(raw, "Control").is_some_and(|v| on_off_from_wire(&v));
        let bass = xml::tag_text(raw, "Bass").and_then(|v| v.parse().ok()).unwrap_or(0);
        let treble = xml::tag_text(raw, "Treble").and_then(|v| v.parse().ok()).unwrap_or(0);
        Ok(Self { enabled, bass, treble })
    }

    pub fn control_wire(enabled: bool) -> &'static str {
        on_off_to_wire(enabled)
    }
}

/// Option Audio Delay / Lip Sync (`option?type=8`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioDelayConfig {
    pub auto_lip_sync: bool,
    pub adjust_ms: u32,
    pub tv_delay_ms: u32,
}

impl AudioDelayConfig {
    pub fn parse(raw: &str) -> Result<Self, String> {
        let auto_lip_sync = xml::tag_text(raw, "AutoLipSync").is_some_and(|v| on_off_from_wire(&v));
        let adjust_ms = xml::tag_text(raw, "Adjust").and_then(|v| v.parse().ok()).unwrap_or(0);
        let tv_delay_ms = xml::tag_text(raw, "TvDelay").and_then(|v| v.parse().ok()).unwrap_or(0);
        Ok(Self { auto_lip_sync, adjust_ms, tv_delay_ms })
    }
}
