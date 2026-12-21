//! Denon / Marantz Web Setup HTTP/XML protocol client (port `11080`).
//!
//! Covers `/ajax/speakers`, `/ajax/audio`, `/ajax/option`, `/ajax/info`, and
//! `/ajax/globals` on modern HEOS-generation Denon/Marantz AVRs (AVR-X3800H,
//! X4800H, X6800H, Cinema 50/40/30, AV10, etc.) as documented in
//! `docs/denon-web-spec.md`.
//!
//! Zero external HTTP/XML crates: runs directly over `tokio::net::TcpStream`
//! with typed getters, paced writes, and read-back verification.

pub mod audio;
pub mod info;
pub mod option;
pub mod speakers;
pub mod xml;

use audio::{AudysseyConfig, DiracLiveConfig, DiracSlot, DynamicVolume, GraphicEqConfig, MultEqMode, SurroundParameters, on_off_to_wire};
use info::{AudioSignalInfo, Brand, SystemInfo};
use option::{AudioDelayConfig, ChannelLevels, DialogEnhancer, ToneConfig};
use speakers::{BassConfig, Crossovers, DistanceUnit, Distances, Levels, SubwooferMode};
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;
use thiserror::Error;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;

/// Default Denon / Marantz Web Setup HTTP port.
pub const DEFAULT_PORT: u16 = 11080;

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(3);
const WRITE_PACE: Duration = Duration::from_millis(60);
const READBACK_SETTLE: Duration = Duration::from_millis(120);
const VERIFY_PASSES: usize = 4;

#[derive(Debug, Error)]
pub enum Error {
    #[error("AVR web setup ({addr}) unreachable: {source}")]
    Unavailable { addr: SocketAddr, source: io::Error },
    #[error("AVR web setup ({addr}) timed out")]
    Timeout { addr: SocketAddr },
    #[error("AVR web setup ({addr}) HTTP {status} for {path}")]
    Http { addr: SocketAddr, status: u16, path: String },
    #[error("AVR web setup ({addr}) I/O error: {source}")]
    Io { addr: SocketAddr, source: io::Error },
    #[error("invalid XML from AVR web setup ({path}): {detail}")]
    Parse { path: String, detail: String },
    #[error("AVR web setup read-back mismatch: {0}")]
    Verify(String),
}

impl Error {
    /// True when the AVR does not expose the Web Setup HTTP server (e.g. older
    /// Denon models without port 11080).
    pub fn is_unavailable(&self) -> bool {
        matches!(self, Self::Unavailable { .. } | Self::Timeout { .. })
    }
}

/// Async client for Denon / Marantz Web Setup (`/ajax/<group>/{get_config,set_config}`).
#[derive(Debug, Clone)]
pub struct DenonWeb {
    pub host: IpAddr,
    pub port: u16,
    pub timeout: Duration,
    pub write_pace: Duration,
    pub readback_settle: Duration,
}

impl DenonWeb {
    pub fn new(host: IpAddr) -> Self {
        Self::with_port(host, DEFAULT_PORT)
    }

    pub fn with_port(host: IpAddr, port: u16) -> Self {
        Self {
            host,
            port,
            timeout: DEFAULT_TIMEOUT,
            write_pace: WRITE_PACE,
            readback_settle: READBACK_SETTLE,
        }
    }

    pub fn addr(&self) -> SocketAddr {
        SocketAddr::new(self.host, self.port)
    }

    /// Low-level `GET /ajax/{group}/get_config?type={type_id}`.
    pub async fn get_raw(&self, group: &str, type_id: u32) -> Result<String, Error> {
        let path = format!("/ajax/{group}/get_config?type={type_id}");
        self.http_get(&path).await
    }

    /// Low-level `GET /ajax/{group}/set_config?type={type_id}&data={urlencoded(xml_data)}`.
    pub async fn set_raw(&self, group: &str, type_id: u32, xml_data: &str) -> Result<String, Error> {
        let path = format!("/ajax/{group}/set_config?type={type_id}&data={}", xml::url_encode(xml_data));
        let res = self.http_get(&path).await?;
        if !self.write_pace.is_zero() {
            tokio::time::sleep(self.write_pace).await;
        }
        Ok(res)
    }

    /// Quick reachability probe (`globals?type=1`). Returns `true` if the AVR
    /// exposes the Web Setup HTTP server.
    pub async fn is_available(&self) -> bool {
        self.get_raw("globals", 1).await.is_ok()
    }

    // -------------------------------------------------------------------------
    // /ajax/speakers
    // -------------------------------------------------------------------------

    /// Read per-speaker distances (`speakers?type=4`).
    pub async fn distances(&self) -> Result<Distances, Error> {
        let raw = self.get_raw("speakers", 4).await?;
        Distances::parse(&raw).map_err(|detail| Error::Parse { path: "speakers?type=4".into(), detail })
    }

    /// Set one speaker's distance (`speakers?type=4`).
    pub async fn set_distance(&self, index: u32, value: &str) -> Result<(), Error> {
        let spk = xml::elem_attr("Speaker", "index", &index.to_string(), &xml::escape_xml(value));
        let payload = xml::elem("Distances", &xml::elem("List", &spk));
        self.set_raw("speakers", 4, &payload).await?;
        Ok(())
    }

    /// Set distance display unit (`speakers?type=4`).
    pub async fn set_distance_unit(&self, unit: DistanceUnit) -> Result<(), Error> {
        self.set_raw("speakers", 4, &xml::elem("Unit", &unit.to_wire())).await?;
        Ok(())
    }

    /// Write all differing editable speaker distances in `target` and verify
    /// every entry via read-back from `speakers?type=4`.
    pub async fn write_distances_verified(&self, current: &Distances, target: &Distances) -> Result<(), Error> {
        let mut now = current.clone();
        for _ in 0..VERIFY_PASSES {
            let mut wrote = false;
            for want in target.editable() {
                let cur = now.speakers.iter().find(|s| s.index == want.index).map(|s| s.value.as_str());
                if cur != Some(want.value.as_str()) {
                    self.set_distance(want.index, &want.value).await?;
                    wrote = true;
                }
            }
            if !wrote {
                break;
            }
            if !self.readback_settle.is_zero() {
                tokio::time::sleep(self.readback_settle).await;
            }
            now = self.distances().await?;
        }
        let mut wrong = Vec::new();
        for want in target.editable() {
            let got = now.speakers.iter().find(|s| s.index == want.index).map(|s| s.value.as_str());
            if got != Some(want.value.as_str()) {
                wrong.push(format!(
                    "distance[{}]({}) is {got:?}, expected {:?}",
                    want.index,
                    want.code.as_deref().unwrap_or("?"),
                    want.value
                ));
            }
        }
        if wrong.is_empty() { Ok(()) } else { Err(Error::Verify(wrong.join("; "))) }
    }

    /// Read per-speaker setup trims (`speakers?type=5`).
    pub async fn levels(&self) -> Result<Levels, Error> {
        let raw = self.get_raw("speakers", 5).await?;
        Levels::parse(&raw).map_err(|detail| Error::Parse { path: "speakers?type=5".into(), detail })
    }

    /// Set one speaker's setup trim in tenths of a dB (`speakers?type=5`, e.g. `"-75"` = `-7.5 dB`).
    pub async fn set_level(&self, index: u32, value: &str) -> Result<(), Error> {
        let spk = xml::elem_attr("Speaker", "index", &index.to_string(), &xml::escape_xml(value));
        let payload = xml::elem("List", &spk);
        self.set_raw("speakers", 5, &payload).await?;
        Ok(())
    }

    /// Write all differing editable speaker setup trims and verify via read-back.
    pub async fn write_levels_verified(&self, current: &Levels, target: &Levels) -> Result<(), Error> {
        let mut now = current.clone();
        for _ in 0..VERIFY_PASSES {
            let mut wrote = false;
            for want in target.editable() {
                let cur = now.speakers.iter().find(|s| s.index == want.index).map(|s| s.value.as_str());
                if cur != Some(want.value.as_str()) {
                    self.set_level(want.index, &want.value).await?;
                    wrote = true;
                }
            }
            if !wrote {
                break;
            }
            if !self.readback_settle.is_zero() {
                tokio::time::sleep(self.readback_settle).await;
            }
            now = self.levels().await?;
        }
        let mut wrong = Vec::new();
        for want in target.editable() {
            let got = now.speakers.iter().find(|s| s.index == want.index).map(|s| s.value.as_str());
            if got != Some(want.value.as_str()) {
                wrong.push(format!("level[{}] is {got:?}, expected {:?}", want.index, want.value));
            }
        }
        if wrong.is_empty() { Ok(()) } else { Err(Error::Verify(wrong.join("; "))) }
    }

    /// Read per-group crossovers (`speakers?type=6`).
    pub async fn crossovers(&self) -> Result<Crossovers, Error> {
        let raw = self.get_raw("speakers", 6).await?;
        Crossovers::parse(&raw).map_err(|detail| Error::Parse { path: "speakers?type=6".into(), detail })
    }

    /// Set one speaker group's crossover (`"0"` = Full Band, or Hz like `"80"`).
    pub async fn set_crossover(&self, group_index: u32, hz_or_zero: &str) -> Result<(), Error> {
        let payload = xml::elem_attr("Speaker", "index", &group_index.to_string(), &xml::escape_xml(hz_or_zero));
        self.set_raw("speakers", 6, &payload).await?;
        Ok(())
    }

    /// Write all differing editable speaker crossovers (writing Front `index=0`
    /// first when moving to Full Band, and last when restoring a crossover) and
    /// verify via read-back.
    pub async fn write_crossovers_verified(&self, current: &Crossovers, target: &Crossovers) -> Result<(), Error> {
        let fronts_full = target.groups.iter().any(|g| g.index == 0 && g.value == "0");
        let mut order: Vec<u32> = target
            .groups
            .iter()
            .filter(|g| g.display.is_editable() && g.index != 0)
            .map(|g| g.index)
            .collect();
        if target.groups.iter().any(|g| g.index == 0 && g.display.is_editable()) {
            if fronts_full { order.insert(0, 0) } else { order.push(0) }
        }
        let mut now = current.clone();
        for _ in 0..VERIFY_PASSES {
            let mut wrote = false;
            for idx in &order {
                let Some(want) = target.groups.iter().find(|g| g.index == *idx) else { continue };
                let cur = now.groups.iter().find(|g| g.index == *idx).map(|g| g.value.as_str());
                if cur != Some(want.value.as_str()) {
                    self.set_crossover(*idx, &want.value).await?;
                    wrote = true;
                }
            }
            if !wrote {
                break;
            }
            if !self.readback_settle.is_zero() {
                tokio::time::sleep(self.readback_settle).await;
            }
            now = self.crossovers().await?;
        }
        let mut wrong = Vec::new();
        for want in target.groups.iter().filter(|g| g.display.is_editable()) {
            let got = now.groups.iter().find(|g| g.index == want.index).map(|g| g.value.as_str());
            if got != Some(want.value.as_str()) {
                wrong.push(format!("crossover[{}] is {got:?}, expected {:?}", want.index, want.value));
            }
        }
        if wrong.is_empty() { Ok(()) } else { Err(Error::Verify(wrong.join("; "))) }
    }

    /// Read bass management (`speakers?type=7`).
    pub async fn bass(&self) -> Result<BassConfig, Error> {
        let raw = self.get_raw("speakers", 7).await?;
        BassConfig::parse(&raw).map_err(|detail| Error::Parse { path: "speakers?type=7".into(), detail })
    }

    /// Set Subwoofer Output mode (`speakers?type=16`: `Lfe` or `LfePlusMain`).
    pub async fn set_subwoofer_output(&self, mode: SubwooferMode) -> Result<(), Error> {
        self.set_raw("speakers", 16, &xml::elem("SubwooferOutput", &mode.to_wire())).await?;
        Ok(())
    }

    /// Set LPF for LFE (`speakers?type=17`, e.g. `120` or `250`).
    pub async fn set_lpf_for_lfe(&self, hz: u32) -> Result<(), Error> {
        self.set_raw("speakers", 17, &xml::elem("LPFforLFE", &hz.to_string())).await?;
        Ok(())
    }

    /// Read active Speaker Preset (`speakers?type=11`: `1` or `2`).
    pub async fn speaker_preset(&self) -> Result<u32, Error> {
        let raw = self.get_raw("speakers", 11).await?;
        xml::tag_text(&raw, "SpeakerPreset")
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| Error::Parse { path: "speakers?type=11".into(), detail: "missing <SpeakerPreset>".into() })
    }

    /// Switch active Speaker Preset (`speakers?type=11`: `1` or `2`).
    pub async fn set_speaker_preset(&self, preset: u32) -> Result<(), Error> {
        self.set_raw("speakers", 11, &xml::elem("SpeakerPreset", &preset.to_string())).await?;
        Ok(())
    }

    // -------------------------------------------------------------------------
    // /ajax/audio
    // -------------------------------------------------------------------------

    /// Read Audyssey settings (`audio?type=9`).
    pub async fn audyssey(&self) -> Result<AudysseyConfig, Error> {
        let raw = self.get_raw("audio", 9).await?;
        AudysseyConfig::parse(&raw).map_err(|detail| Error::Parse { path: "audio?type=9".into(), detail })
    }

    pub async fn set_multeq(&self, mode: MultEqMode) -> Result<(), Error> {
        self.set_raw("audio", 9, &xml::elem("MultEQ", &mode.to_wire())).await?;
        Ok(())
    }

    pub async fn set_dynamic_eq(&self, on: bool) -> Result<(), Error> {
        self.set_raw("audio", 9, &xml::elem("DynamicEQ", on_off_to_wire(on))).await?;
        Ok(())
    }

    pub async fn set_dynamic_volume(&self, mode: DynamicVolume) -> Result<(), Error> {
        self.set_raw("audio", 9, &xml::elem("DynamicVolume", &mode.to_wire())).await?;
        Ok(())
    }

    pub async fn set_audyssey_lfc(&self, on: bool) -> Result<(), Error> {
        self.set_raw("audio", 9, &xml::elem("AudysseyLFC", on_off_to_wire(on))).await?;
        Ok(())
    }

    /// Read Dirac Live slot & Bass Control status (`audio?type=14`).
    pub async fn dirac_live(&self) -> Result<DiracLiveConfig, Error> {
        let raw = self.get_raw("audio", 14).await?;
        DiracLiveConfig::parse(&raw).map_err(|detail| Error::Parse { path: "audio?type=14".into(), detail })
    }

    /// Select Dirac Live slot (`audio?type=14`).
    pub async fn set_dirac_slot(&self, slot: DiracSlot) -> Result<(), Error> {
        self.set_raw("audio", 14, &xml::elem("DiracLive", &slot.to_wire())).await?;
        Ok(())
    }

    /// Read Graphic EQ enable (`audio?type=10`).
    pub async fn graphic_eq(&self) -> Result<GraphicEqConfig, Error> {
        let raw = self.get_raw("audio", 10).await?;
        GraphicEqConfig::parse(&raw).map_err(|detail| Error::Parse { path: "audio?type=10".into(), detail })
    }

    pub async fn set_graphic_eq(&self, enabled: bool) -> Result<(), Error> {
        let payload = xml::elem("GraphicEQ", &xml::elem("Enable", on_off_to_wire(enabled)));
        self.set_raw("audio", 10, &payload).await?;
        Ok(())
    }

    /// Read Surround Parameters (`audio?type=4`).
    pub async fn surround_parameters(&self) -> Result<SurroundParameters, Error> {
        let raw = self.get_raw("audio", 4).await?;
        Ok(SurroundParameters::parse(&raw))
    }

    /// Set one Surround Parameter tag (e.g. `"CinemaEQ"`, `"LoudnessManagement"`).
    pub async fn set_surround_parameter(&self, tag: &str, value: &str) -> Result<(), Error> {
        let payload = xml::elem("SurroundParameter", &xml::elem(tag, &xml::escape_xml(value)));
        self.set_raw("audio", 4, &payload).await?;
        Ok(())
    }

    /// Read Bass Sync in ms (`audio?type=11`).
    pub async fn bass_sync(&self) -> Result<u32, Error> {
        let raw = self.get_raw("audio", 11).await?;
        xml::tag_text(&raw, "BassSync")
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| Error::Parse { path: "audio?type=11".into(), detail: "missing <BassSync>".into() })
    }

    pub async fn set_bass_sync(&self, ms: u32) -> Result<(), Error> {
        self.set_raw("audio", 11, &xml::elem("BassSync", &ms.to_string())).await?;
        Ok(())
    }

    // -------------------------------------------------------------------------
    // /ajax/option
    // -------------------------------------------------------------------------

    /// Read Dialog Enhancer (`option?type=2`).
    pub async fn dialog_enhancer(&self) -> Result<DialogEnhancer, Error> {
        let raw = self.get_raw("option", 2).await?;
        xml::tag_text(&raw, "DialogEnhancer")
            .map(|v| DialogEnhancer::from_wire(&v))
            .ok_or_else(|| Error::Parse { path: "option?type=2".into(), detail: "missing <DialogEnhancer>".into() })
    }

    pub async fn set_dialog_enhancer(&self, mode: DialogEnhancer) -> Result<(), Error> {
        self.set_raw("option", 2, &xml::elem("DialogEnhancer", &mode.to_wire())).await?;
        Ok(())
    }

    /// Read per-source Option -> Channel Level Adjust (`option?type=3`).
    pub async fn channel_levels(&self) -> Result<ChannelLevels, Error> {
        let raw = self.get_raw("option", 3).await?;
        ChannelLevels::parse(&raw).map_err(|detail| Error::Parse { path: "option?type=3".into(), detail })
    }

    pub async fn set_channel_level(&self, index: u32, value: &str) -> Result<(), Error> {
        let payload = xml::elem_attr("Speaker", "index", &index.to_string(), &xml::escape_xml(value));
        self.set_raw("option", 3, &payload).await?;
        Ok(())
    }

    pub async fn reset_channel_levels(&self) -> Result<(), Error> {
        self.set_raw("option", 3, "<Reset></Reset>").await?;
        Ok(())
    }

    /// Read Tone Control (`option?type=4`).
    pub async fn tone(&self) -> Result<ToneConfig, Error> {
        let raw = self.get_raw("option", 4).await?;
        ToneConfig::parse(&raw).map_err(|detail| Error::Parse { path: "option?type=4".into(), detail })
    }

    pub async fn set_tone_control(&self, enabled: bool) -> Result<(), Error> {
        self.set_raw("option", 4, &xml::elem("Control", ToneConfig::control_wire(enabled))).await?;
        Ok(())
    }

    /// Read Audio Delay / Lip Sync (`option?type=8`).
    pub async fn audio_delay(&self) -> Result<AudioDelayConfig, Error> {
        let raw = self.get_raw("option", 8).await?;
        AudioDelayConfig::parse(&raw).map_err(|detail| Error::Parse { path: "option?type=8".into(), detail })
    }

    // -------------------------------------------------------------------------
    // /ajax/info & /ajax/globals
    // -------------------------------------------------------------------------

    pub async fn system_info(&self) -> Result<SystemInfo, Error> {
        let raw = self.get_raw("info", 1).await?;
        SystemInfo::parse(&raw).map_err(|detail| Error::Parse { path: "info?type=1".into(), detail })
    }

    pub async fn audio_signal_info(&self) -> Result<AudioSignalInfo, Error> {
        let raw = self.get_raw("info", 2).await?;
        AudioSignalInfo::parse(&raw).map_err(|detail| Error::Parse { path: "info?type=2".into(), detail })
    }

    pub async fn brand(&self) -> Result<Brand, Error> {
        let raw = self.get_raw("globals", 1).await?;
        Ok(Brand::from_wire(&xml::tag_text(&raw, "Brand").unwrap_or_default()))
    }

    pub async fn friendly_name(&self) -> Result<String, Error> {
        let raw = self.get_raw("globals", 3).await?;
        Ok(xml::tag_text(&raw, "FriendlyName").unwrap_or_default())
    }

    pub async fn setup_lock(&self) -> Result<bool, Error> {
        let raw = self.get_raw("globals", 8).await?;
        Ok(xml::tag_text(&raw, "SetupLock").is_some_and(|v| v == "1"))
    }

    // -------------------------------------------------------------------------
    // HTTP/1.1 transport
    // -------------------------------------------------------------------------

    async fn http_get(&self, path: &str) -> Result<String, Error> {
        let addr = self.addr();
        let mut stream = timeout(self.timeout, TcpStream::connect(addr))
            .await
            .map_err(|_| Error::Timeout { addr })?
            .map_err(|source| Error::Unavailable { addr, source })?;

        let host_hdr = match self.host {
            IpAddr::V6(v6) => format!("[{v6}]:{}", self.port),
            IpAddr::V4(v4) => format!("{v4}:{}", self.port),
        };
        let req = format!("GET {path} HTTP/1.1\r\nHost: {host_hdr}\r\nConnection: close\r\n\r\n");

        timeout(self.timeout, async {
            stream.write_all(req.as_bytes()).await?;
            stream.flush().await
        })
        .await
        .map_err(|_| Error::Timeout { addr })?
        .map_err(|source| Error::Io { addr, source })?;

        let mut raw = Vec::new();
        timeout(self.timeout, stream.read_to_end(&mut raw))
            .await
            .map_err(|_| Error::Timeout { addr })?
            .map_err(|source| Error::Io { addr, source })?;

        let split = raw
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .ok_or_else(|| Error::Parse { path: path.into(), detail: "incomplete HTTP response".into() })?;
        let head = std::str::from_utf8(&raw[..split]).unwrap_or("");
        let status: u16 = head
            .lines()
            .next()
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        if !(200..300).contains(&status) {
            return Err(Error::Http { addr, status, path: path.into() });
        }
        Ok(String::from_utf8_lossy(&raw[split + 4..]).into_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex};
    use tokio::net::TcpListener;

    #[test]
    fn parses_real_x3800h_xml_payloads() {
        let dist_xml = r#"<?xml version="1.0" encoding="utf-8"?><Distances mode="normal"><Unit>2</Unit><MsecMax>50</MsecMax><Step>1</Step><List><Speaker index="0" display="3">409</Speaker><Speaker index="1" display="3">414</Speaker><Speaker index="2" display="3">433</Speaker><Speaker index="3" display="3">669</Speaker><Speaker index="7" display="3">188</Speaker><Speaker index="8" display="3">170</Speaker></List></Distances>"#;
        let d = Distances::parse(dist_xml).unwrap();
        assert_eq!(d.unit, DistanceUnit::Meters);
        assert_eq!(d.editable().len(), 6);
        assert_eq!(d.speakers[0].code.as_deref(), Some("FL"));
        assert_eq!(d.speakers[3].code.as_deref(), Some("SW1"));
        assert_eq!(d.speakers[3].value, "669");

        let lvl_xml = r#"<Levels mode="normal"><List><Speaker index="0" display="3">-75</Speaker><Speaker index="1" display="3">-45</Speaker><Speaker index="30" display="3">0</Speaker></List></Levels>"#;
        let l = Levels::parse(lvl_xml).unwrap();
        assert_eq!(l.speakers[0].code.as_deref(), Some("FL"));
        assert_eq!(l.speakers[1].code.as_deref(), Some("C"));
        assert_eq!(l.speakers[2].code.as_deref(), Some("SW1"));
        assert_eq!(l.speakers[0].value, "-75");

        let xo_xml = r#"<Crossovers mode="normal"><List><Speaker index="0" display="3">80</Speaker><Speaker index="1" display="3">80</Speaker><Speaker index="2" display="3">100</Speaker></List><SelectableValue><List><Item>0</Item><Item>40</Item><Item>80</Item></List></SelectableValue></Crossovers>"#;
        let xo = Crossovers::parse(xo_xml).unwrap();
        assert_eq!(xo.groups.len(), 3);
        assert_eq!(xo.selectable_hz, vec![0, 40, 80]);
        assert!(xo.full_band().groups.iter().all(|g| g.value == "0"));

        let bass_xml = r#"<Bass><SubwooferOutput display="3">2</SubwooferOutput><LPFforLFE display="3">120</LPFforLFE><LFEDistribution display="1"><List><Speaker index="0" display="1">-6</Speaker></List></LFEDistribution></Bass>"#;
        let b = BassConfig::parse(bass_xml).unwrap();
        assert_eq!(b.subwoofer_output, SubwooferMode::LfePlusMain);
        assert_eq!(b.lpf_for_lfe_hz, 120);

        let audy_xml = r#"<Audyssey><Setup>1</Setup><MultEQ group="3" display="3">1</MultEQ><DynamicEQ display="3" gray="0">2</DynamicEQ><ReferenceLevelOffset display="2" gray="4">0</ReferenceLevelOffset><DynamicVolume display="3" gray="0">4</DynamicVolume><AudysseyLFC display="3" gray="0">2</AudysseyLFC></Audyssey>"#;
        let a = AudysseyConfig::parse(audy_xml).unwrap();
        assert_eq!(a.multeq, MultEqMode::Reference);
        assert!(!a.dynamic_eq);
        assert_eq!(a.dynamic_volume, DynamicVolume::Off);
        assert!(!a.audyssey_lfc);

        let dirac_xml = r#"<DiracLive><Value>1</Value><BassControl>0</BassControl><Name display="1" index="0"/><Name display="1" index="1"/><Name display="1" index="2"/></DiracLive>"#;
        let dl = DiracLiveConfig::parse(dirac_xml).unwrap();
        assert_eq!(dl.slot, DiracSlot::Off);
        assert!(!dl.bass_control);

        let geq_xml = r#"<GraphicEQ><Headphone><Inserted>2</Inserted><Enable>2</Enable></Headphone><Enable>1</Enable></GraphicEQ>"#;
        assert!(GraphicEqConfig::parse(geq_xml).unwrap().enabled);

        assert_eq!(DialogEnhancer::from_wire("3"), DialogEnhancer::Medium);
        let tone_xml = r#"<Tone><Control>2</Control><Bass display="2">0</Bass><Treble display="2">0</Treble></Tone>"#;
        assert!(!ToneConfig::parse(tone_xml).unwrap().enabled);
    }

    fn percent_decode(s: &str) -> String {
        let mut out = Vec::new();
        let b = s.as_bytes();
        let mut i = 0;
        while i < b.len() {
            if b[i] == b'%' && i + 2 < b.len() {
                if let Ok(v) = u8::from_str_radix(std::str::from_utf8(&b[i + 1..i + 3]).unwrap_or(""), 16) {
                    out.push(v);
                    i += 3;
                    continue;
                }
            }
            out.push(b[i]);
            i += 1;
        }
        String::from_utf8_lossy(&out).into_owned()
    }

    #[tokio::test]
    async fn client_verified_distances_crossovers_and_dsp_roundtrip() {
        #[derive(Default)]
        struct FakeAvr {
            distances: BTreeMap<u32, String>,
            crossovers: BTreeMap<u32, String>,
            multeq: String,
            dialog: String,
        }
        let state = Arc::new(Mutex::new(FakeAvr {
            distances: BTreeMap::from([(0, "409".into()), (1, "414".into()), (3, "669".into())]),
            crossovers: BTreeMap::from([(0, "80".into()), (1, "80".into()), (2, "100".into())]),
            multeq: "1".into(),
            dialog: "3".into(),
        }));

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let srv_state = Arc::clone(&state);

        let task = tokio::spawn(async move {
            while let Ok((mut s, _)) = listener.accept().await {
                let st = Arc::clone(&srv_state);
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 4096];
                    let n = s.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let path = req.lines().next().and_then(|l| l.split_whitespace().nth(1)).unwrap_or("");
                    let body = {
                        let mut avr = st.lock().unwrap();
                        if path == "/ajax/globals/get_config?type=1" {
                            "<Brand>1</Brand>".into()
                        } else if path == "/ajax/speakers/get_config?type=4" {
                            let items: String = avr
                                .distances
                                .iter()
                                .map(|(i, v)| format!("<Speaker index=\"{i}\" display=\"3\">{v}</Speaker>"))
                                .collect();
                            format!("<Distances><Unit>2</Unit><List>{items}</List></Distances>")
                        } else if path.starts_with("/ajax/speakers/set_config?type=4&data=") {
                            let xml = percent_decode(path.split("data=").nth(1).unwrap_or(""));
                            for el in xml::find_all_tags(&xml, "Speaker") {
                                if let Some(idx) = el.attr("index").and_then(|s| s.parse().ok()) {
                                    avr.distances.insert(idx, el.text());
                                }
                            }
                            "OK".into()
                        } else if path == "/ajax/speakers/get_config?type=6" {
                            let items: String = avr
                                .crossovers
                                .iter()
                                .map(|(i, v)| format!("<Speaker index=\"{i}\" display=\"3\">{v}</Speaker>"))
                                .collect();
                            format!("<Crossovers><List>{items}</List></Crossovers>")
                        } else if path.starts_with("/ajax/speakers/set_config?type=6&data=") {
                            let xml = percent_decode(path.split("data=").nth(1).unwrap_or(""));
                            // Enforce real Denon rule: non-front speakers clamp to 40 Hz unless Front == 0 (Full Band)!
                            let fronts_full = avr.crossovers.get(&0).map(String::as_str) == Some("0");
                            for el in xml::find_all_tags(&xml, "Speaker") {
                                if let Some(idx) = el.attr("index").and_then(|s| s.parse().ok()) {
                                    let val = if idx != 0 && el.text() == "0" && !fronts_full {
                                        "40".into()
                                    } else {
                                        el.text()
                                    };
                                    avr.crossovers.insert(idx, val);
                                }
                            }
                            "OK".into()
                        } else if path == "/ajax/audio/get_config?type=9" {
                            format!("<Audyssey><MultEQ>{}</MultEQ><DynamicEQ>2</DynamicEQ><DynamicVolume>4</DynamicVolume><AudysseyLFC>2</AudysseyLFC></Audyssey>", avr.multeq)
                        } else if path.starts_with("/ajax/audio/set_config?type=9&data=") {
                            let xml = percent_decode(path.split("data=").nth(1).unwrap_or(""));
                            if let Some(m) = xml::tag_text(&xml, "MultEQ") {
                                avr.multeq = m;
                            }
                            "OK".into()
                        } else if path == "/ajax/option/get_config?type=2" {
                            format!("<DialogEnhancer>{}</DialogEnhancer>", avr.dialog)
                        } else if path.starts_with("/ajax/option/set_config?type=2&data=") {
                            let xml = percent_decode(path.split("data=").nth(1).unwrap_or(""));
                            if let Some(d) = xml::tag_text(&xml, "DialogEnhancer") {
                                avr.dialog = d;
                            }
                            "OK".into()
                        } else {
                            String::new()
                        }
                    };
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = s.write_all(resp.as_bytes()).await;
                });
            }
        });

        let mut client = DenonWeb::with_port("127.0.0.1".parse().unwrap(), port);
        client.write_pace = Duration::ZERO;
        client.readback_settle = Duration::ZERO;

        assert!(client.is_available().await);
        assert_eq!(client.brand().await.unwrap(), Brand::Denon);

        // Distances zero + restore round-trip
        let saved_d = client.distances().await.unwrap();
        let zero_d = saved_d.zeroed();
        client.write_distances_verified(&saved_d, &zero_d).await.unwrap();
        assert_eq!(client.distances().await.unwrap(), zero_d);
        client.write_distances_verified(&zero_d, &saved_d).await.unwrap();
        assert_eq!(client.distances().await.unwrap(), saved_d);

        // Crossovers full-band (fronts-first rule!) + restore round-trip
        let saved_xo = client.crossovers().await.unwrap();
        let full_xo = saved_xo.full_band();
        client.write_crossovers_verified(&saved_xo, &full_xo).await.unwrap();
        assert_eq!(client.crossovers().await.unwrap().groups.iter().all(|g| g.value == "0"), true);
        client.write_crossovers_verified(&full_xo, &saved_xo).await.unwrap();
        assert_eq!(client.crossovers().await.unwrap().groups, saved_xo.groups);

        // Audyssey & Dialog Enhancer
        assert_eq!(client.audyssey().await.unwrap().multeq, MultEqMode::Reference);
        client.set_multeq(MultEqMode::Off).await.unwrap();
        assert_eq!(client.audyssey().await.unwrap().multeq, MultEqMode::Off);

        assert_eq!(client.dialog_enhancer().await.unwrap(), DialogEnhancer::Medium);
        client.set_dialog_enhancer(DialogEnhancer::Off).await.unwrap();
        assert_eq!(client.dialog_enhancer().await.unwrap(), DialogEnhancer::Off);

        task.abort();
    }
}
