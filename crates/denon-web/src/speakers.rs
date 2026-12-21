//! `/ajax/speakers/{get_config,set_config}` typed models and helpers.

use crate::xml::{self, DisplayState};
use serde::{Deserialize, Serialize};

/// Speaker distance unit reported by `<Unit>` in `speakers?type=4`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DistanceUnit {
    /// `1` — feet (values encoded in tenths of a foot, e.g. `134` = 13.4 ft).
    Feet,
    /// `2` — meters (values encoded in centimeters, e.g. `409` = 4.09 m).
    Meters,
    /// `3` — milliseconds (values encoded in tenths of a ms).
    Milliseconds,
    Unknown(u32),
}

impl DistanceUnit {
    pub fn from_wire(s: &str) -> Self {
        match s.trim() {
            "1" => Self::Feet,
            "2" => Self::Meters,
            "3" => Self::Milliseconds,
            other => Self::Unknown(other.parse().unwrap_or(0)),
        }
    }

    pub fn to_wire(self) -> String {
        match self {
            Self::Feet => "1".into(),
            Self::Meters => "2".into(),
            Self::Milliseconds => "3".into(),
            Self::Unknown(v) => v.to_string(),
        }
    }
}

/// One `<Speaker index="N" display="D">value</Speaker>` item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexedSpeaker {
    pub index: u32,
    pub display: DisplayState,
    pub value: String,
    /// Canonical IMPULSE channel code if known for this table (e.g. `"FL"`, `"SW1"`).
    pub code: Option<String>,
}

/// Map `speakers?type=4` (Distances) speaker index `0..=33` to canonical channel code.
pub fn distance_speaker_code(index: u32) -> Option<&'static str> {
    Some(match index {
        0 => "FL",
        1 => "FR",
        2 => "C",
        3 => "SW1",
        4 => "SW2",
        5 => "SW3",
        6 => "SW4",
        7 => "SLA",
        8 => "SRA",
        9 => "SBL",
        10 => "SBR",
        11 => "SB",
        12 => "FWL",
        13 => "FWR",
        14 => "FHL",
        15 => "FHR",
        16 => "FDL",
        17 => "FDR",
        18 => "TFL",
        19 => "TFR",
        20 => "TML",
        21 => "TMR",
        22 => "SDL",
        23 => "SDR",
        24 => "TRL",
        25 => "TRR",
        26 => "SHL",
        27 => "SHR",
        28 => "RHL",
        29 => "RHR",
        30 => "BDL",
        31 => "BDR",
        32 => "CH",
        33 => "TS",
        _ => return None,
    })
}

/// Map `speakers?type=5` (Levels) speaker index `0..=35` to canonical channel code.
pub fn level_speaker_code(index: u32) -> Option<&'static str> {
    Some(match index {
        0 => "FL",
        1 => "C",
        2 => "FR",
        3 => "FWR",
        4 => "SRA",
        5 => "SBR",
        6 => "SB",
        7 => "SBL",
        8 => "SLA",
        9 => "FWL",
        10 => "FHR",
        11 => "FDR",
        12 => "TFR",
        13 => "TMR",
        14 => "SDR",
        15 => "TRR",
        16 => "SHR",
        17 => "RHR",
        18 => "BDR",
        19 => "BDL",
        20 => "RHL",
        21 => "SHL",
        22 => "TRL",
        23 => "SDL",
        24 => "TML",
        25 => "TFL",
        26 => "FDL",
        27 => "FHL",
        28 => "CH",
        29 => "TS",
        30 => "SW1",
        31 => "SW2",
        32 => "SW3",
        33 => "SW4",
        34 => "SW1+2",
        35 => "SWAll",
        _ => return None,
    })
}

/// Map `speakers?type=6` (Crossovers) speaker group index `0..=15` to label.
pub fn crossover_group_code(index: u32) -> Option<&'static str> {
    Some(match index {
        0 => "Front",
        1 => "Center",
        2 => "Surround",
        3 => "SurroundBack",
        4 => "FrontWide",
        5 => "FrontHeight",
        6 => "FrontDolby",
        7 => "TopFront",
        8 => "TopMiddle",
        9 => "SurroundDolby",
        10 => "TopRear",
        11 => "SurroundHeight",
        12 => "RearHeight",
        13 => "BackDolby",
        14 => "CenterHeight",
        15 => "TopSurround",
        _ => return None,
    })
}

/// Per-speaker distances (`speakers?type=4`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Distances {
    pub unit: DistanceUnit,
    pub step: Option<u32>,
    pub speakers: Vec<IndexedSpeaker>,
}

impl Distances {
    pub fn parse(raw: &str) -> Result<Self, String> {
        let unit = xml::tag_text(raw, "Unit")
            .map(|u| DistanceUnit::from_wire(&u))
            .unwrap_or(DistanceUnit::Meters);
        let step = xml::tag_text(raw, "Step").and_then(|s| s.parse().ok());
        let list = xml::find_tag(raw, "List").ok_or("Distances XML missing <List>")?;
        let speakers = parse_speaker_list(list.body, distance_speaker_code);
        Ok(Self { unit, step, speakers })
    }

    /// Editable speakers only (`display="3"`).
    pub fn editable(&self) -> Vec<&IndexedSpeaker> {
        self.speakers.iter().filter(|s| s.display.is_editable()).collect()
    }

    /// Copy with every editable speaker zeroed (`"0"`).
    pub fn zeroed(&self) -> Self {
        let mut copy = self.clone();
        for s in &mut copy.speakers {
            if s.display.is_editable() {
                s.value = "0".into();
            }
        }
        copy
    }
}

/// Per-speaker setup levels in tenths of a dB (`speakers?type=5`, e.g. `-75` = `-7.5 dB`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Levels {
    pub speakers: Vec<IndexedSpeaker>,
}

impl Levels {
    pub fn parse(raw: &str) -> Result<Self, String> {
        let list = xml::find_tag(raw, "List").ok_or("Levels XML missing <List>")?;
        let speakers = parse_speaker_list(list.body, level_speaker_code);
        Ok(Self { speakers })
    }

    pub fn editable(&self) -> Vec<&IndexedSpeaker> {
        self.speakers.iter().filter(|s| s.display.is_editable()).collect()
    }

    /// Copy with every editable speaker set to `"0"` (`0.0 dB`).
    pub fn zeroed(&self) -> Self {
        let mut copy = self.clone();
        for s in &mut copy.speakers {
            if s.display.is_editable() {
                s.value = "0".into();
            }
        }
        copy
    }
}

/// Per-group crossovers (`speakers?type=6`: `"0"` = Full Band, or Hz like `"80"`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Crossovers {
    pub groups: Vec<IndexedSpeaker>,
    pub selectable_hz: Vec<u32>,
}

impl Crossovers {
    pub fn parse(raw: &str) -> Result<Self, String> {
        let list = xml::find_tag(raw, "List").ok_or("Crossovers XML missing <List>")?;
        let groups = parse_speaker_list(list.body, crossover_group_code);
        let selectable_hz = xml::find_tag(raw, "SelectableValue")
            .map(|sv| {
                xml::find_all_tags(sv.body, "Item")
                    .into_iter()
                    .filter_map(|i| i.text().parse::<u32>().ok())
                    .collect()
            })
            .unwrap_or_default();
        Ok(Self { groups, selectable_hz })
    }

    /// Copy with every editable group set to Full Band (`"0"`).
    pub fn full_band(&self) -> Self {
        let mut copy = self.clone();
        for g in &mut copy.groups {
            if g.display.is_editable() {
                g.value = "0".into();
            }
        }
        copy
    }
}

/// Subwoofer mode (`speakers?type=7` & `type=16`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SubwooferMode {
    /// `1` — LFE only.
    Lfe,
    /// `2` — LFE + Main.
    LfePlusMain,
    Unknown(u32),
}

impl SubwooferMode {
    pub fn from_wire(s: &str) -> Self {
        match s.trim() {
            "1" => Self::Lfe,
            "2" => Self::LfePlusMain,
            other => Self::Unknown(other.parse().unwrap_or(0)),
        }
    }

    pub fn to_wire(self) -> String {
        match self {
            Self::Lfe => "1".into(),
            Self::LfePlusMain => "2".into(),
            Self::Unknown(v) => v.to_string(),
        }
    }
}

/// Bass management settings (`speakers?type=7`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BassConfig {
    pub subwoofer_output: SubwooferMode,
    pub lpf_for_lfe_hz: u32,
    pub lfe_distribution: Vec<IndexedSpeaker>,
}

impl BassConfig {
    pub fn parse(raw: &str) -> Result<Self, String> {
        let subwoofer_output = xml::tag_text(raw, "SubwooferOutput")
            .map(|v| SubwooferMode::from_wire(&v))
            .ok_or("Bass XML missing <SubwooferOutput>")?;
        let lpf_for_lfe_hz = xml::tag_text(raw, "LPFforLFE")
            .and_then(|v| v.parse().ok())
            .ok_or("Bass XML missing <LPFforLFE>")?;
        let lfe_distribution = xml::find_tag(raw, "LFEDistribution")
            .and_then(|d| xml::find_tag(d.body, "List"))
            .map(|l| parse_speaker_list(l.body, crossover_group_code))
            .unwrap_or_default();
        Ok(Self { subwoofer_output, lpf_for_lfe_hz, lfe_distribution })
    }
}

pub(crate) fn parse_speaker_list(
    list_inner: &str,
    code_fn: fn(u32) -> Option<&'static str>,
) -> Vec<IndexedSpeaker> {
    xml::find_all_tags(list_inner, "Speaker")
        .into_iter()
        .filter_map(|el| {
            let index = el.attr("index")?.parse::<u32>().ok()?;
            let value = el.text();
            if value.is_empty() {
                return None;
            }
            Some(IndexedSpeaker {
                index,
                display: el.display(),
                value,
                code: code_fn(index).map(str::to_string),
            })
        })
        .collect()
}
