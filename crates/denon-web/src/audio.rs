//! `/ajax/audio/{get_config,set_config}` typed models (Audyssey, Dirac Live,
//! Graphic EQ, Surround Parameters, Subwoofer Level Adjust, Bass Sync, Restorer).

use crate::xml::{self, DisplayState};
use serde::{Deserialize, Serialize};

/// Audyssey MultEQ mode (`audio?type=9` `<MultEQ>`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MultEqMode {
    /// `1` — Reference
    Reference,
    /// `2` — L/R Bypass
    LrBypass,
    /// `3` — Flat
    Flat,
    /// `4` — Off
    Off,
    Unknown(u32),
}

impl MultEqMode {
    pub fn from_wire(s: &str) -> Self {
        match s.trim() {
            "1" => Self::Reference,
            "2" => Self::LrBypass,
            "3" => Self::Flat,
            "4" => Self::Off,
            other => Self::Unknown(other.parse().unwrap_or(0)),
        }
    }

    pub fn to_wire(self) -> String {
        match self {
            Self::Reference => "1".into(),
            Self::LrBypass => "2".into(),
            Self::Flat => "3".into(),
            Self::Off => "4".into(),
            Self::Unknown(v) => v.to_string(),
        }
    }
}

/// Audyssey Dynamic Volume mode (`audio?type=9` `<DynamicVolume>`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DynamicVolume {
    /// `1` — Heavy
    Heavy,
    /// `2` — Medium
    Medium,
    /// `3` — Light
    Light,
    /// `4` — Off
    Off,
    Unknown(u32),
}

impl DynamicVolume {
    pub fn from_wire(s: &str) -> Self {
        match s.trim() {
            "1" => Self::Heavy,
            "2" => Self::Medium,
            "3" => Self::Light,
            "4" => Self::Off,
            other => Self::Unknown(other.parse().unwrap_or(0)),
        }
    }

    pub fn to_wire(self) -> String {
        match self {
            Self::Heavy => "1".into(),
            Self::Medium => "2".into(),
            Self::Light => "3".into(),
            Self::Off => "4".into(),
            Self::Unknown(v) => v.to_string(),
        }
    }
}

/// Denon Web Setup standard boolean (`1 = On`, `2 = Off`).
pub fn on_off_from_wire(s: &str) -> bool {
    s.trim() == "1"
}

pub fn on_off_to_wire(on: bool) -> &'static str {
    if on { "1" } else { "2" }
}

/// Audyssey settings (`audio?type=9`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudysseyConfig {
    pub multeq: MultEqMode,
    pub dynamic_eq: bool,
    pub reference_level_offset: Option<u32>,
    pub dynamic_volume: DynamicVolume,
    pub audyssey_lfc: bool,
    pub containment_amount: Option<u32>,
}

impl AudysseyConfig {
    pub fn parse(raw: &str) -> Result<Self, String> {
        let multeq = xml::tag_text(raw, "MultEQ")
            .map(|v| MultEqMode::from_wire(&v))
            .ok_or("Audyssey XML missing <MultEQ>")?;
        let dynamic_eq = xml::tag_text(raw, "DynamicEQ").is_some_and(|v| on_off_from_wire(&v));
        let reference_level_offset = xml::tag_text(raw, "ReferenceLevelOffset").and_then(|v| v.parse().ok());
        let dynamic_volume = xml::tag_text(raw, "DynamicVolume")
            .map(|v| DynamicVolume::from_wire(&v))
            .unwrap_or(DynamicVolume::Off);
        let audyssey_lfc = xml::tag_text(raw, "AudysseyLFC").is_some_and(|v| on_off_from_wire(&v));
        let containment_amount = xml::tag_text(raw, "Containmentamount").and_then(|v| v.parse().ok());
        Ok(Self {
            multeq,
            dynamic_eq,
            reference_level_offset,
            dynamic_volume,
            audyssey_lfc,
            containment_amount,
        })
    }
}

/// Dirac Live slot selection (`audio?type=14` and `option?type=7`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DiracSlot {
    /// `1` — Off
    Off,
    /// `2` — Slot 1
    Slot1,
    /// `3` — Slot 2
    Slot2,
    /// `4` — Slot 3
    Slot3,
    Unknown(u32),
}

impl DiracSlot {
    pub fn from_wire(s: &str) -> Self {
        match s.trim() {
            "1" => Self::Off,
            "2" => Self::Slot1,
            "3" => Self::Slot2,
            "4" => Self::Slot3,
            other => Self::Unknown(other.parse().unwrap_or(0)),
        }
    }

    pub fn to_wire(self) -> String {
        match self {
            Self::Off => "1".into(),
            Self::Slot1 => "2".into(),
            Self::Slot2 => "3".into(),
            Self::Slot3 => "4".into(),
            Self::Unknown(v) => v.to_string(),
        }
    }
}

/// Dirac Live status (`audio?type=14`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiracLiveConfig {
    pub slot: DiracSlot,
    pub bass_control: bool,
    pub slot_names: Vec<(u32, String)>,
}

impl DiracLiveConfig {
    pub fn parse(raw: &str) -> Result<Self, String> {
        let slot = xml::tag_text(raw, "Value")
            .map(|v| DiracSlot::from_wire(&v))
            .ok_or("DiracLive XML missing <Value>")?;
        let bass_control = xml::tag_text(raw, "BassControl").is_some_and(|v| v.trim() != "0");
        let slot_names = xml::find_all_tags(raw, "Name")
            .into_iter()
            .filter_map(|el| {
                let idx = el.attr("index")?.parse::<u32>().ok()?;
                let name = el.text();
                (!name.is_empty()).then_some((idx, name))
            })
            .collect();
        Ok(Self { slot, bass_control, slot_names })
    }
}

/// Graphic EQ enable status (`audio?type=10`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphicEqConfig {
    pub enabled: bool,
}

impl GraphicEqConfig {
    pub fn parse(raw: &str) -> Result<Self, String> {
        // The main-speaker `<Enable>` appears after `</Headphone>` (last `<Enable>` in the doc).
        let enabled = xml::find_all_tags(raw, "Enable")
            .last()
            .is_some_and(|el| on_off_from_wire(&el.text()));
        Ok(Self { enabled })
    }
}

/// Active Surround Parameter toggles (`audio?type=4`). Only parameters currently
/// editable (`display="3"`) have `Some(...)` values.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SurroundParameters {
    pub cinema_eq: Option<String>,
    pub loudness_management: Option<String>,
    pub dynamic_compression: Option<String>,
    pub low_frequency_effects: Option<String>,
    pub speaker_virtualizer: Option<String>,
    pub center_spread: Option<String>,
    pub subwoofer_enabled: Option<String>,
}

impl SurroundParameters {
    pub fn parse(raw: &str) -> Self {
        let active_val = |tag: &str| -> Option<String> {
            let el = xml::find_tag(raw, tag)?;
            if el.display() != DisplayState::Editable {
                return None;
            }
            let txt = el.text();
            (!txt.is_empty()).then_some(txt)
        };
        Self {
            cinema_eq: active_val("CinemaEQ"),
            loudness_management: active_val("LoudnessManagement"),
            dynamic_compression: active_val("DynamicCompression"),
            low_frequency_effects: active_val("LowFrequencyEffects"),
            speaker_virtualizer: active_val("SpeakerVirtualizer"),
            center_spread: active_val("CenterSpread"),
            subwoofer_enabled: active_val("Subwoofer"),
        }
    }
}
