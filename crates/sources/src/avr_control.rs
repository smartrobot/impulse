//! Multi-brand AVR network control abstraction for HDMI / Kodi measurement.
//!
//! Denon and Marantz AVRs support automated volume control, read-only status
//! queries, and full raw-mode EQ/bass/trim/distance bypass & restore over
//! Telnet (`:23`) and Web Setup (`:11080`).
//!
//! Other brands (Arcam, Yamaha, Pioneer, Onkyo, Integra, Anthem, NAD, and
//! generic AVRs) work immediately over HDMI / Kodi in **manual AVR control**
//! mode (user sets AVR volume and Pure Direct / EQ Off manually), while
//! providing typed extension points below for future per-brand network
//! control drivers:
//!
//! - **Onkyo / Integra / Pioneer:** eISCP (TCP port `60128`)
//! - **Yamaha:** YXC — Yamaha Extended Control (HTTP JSON API)
//! - **Anthem:** Anthem IP Control (TCP port `14999`, ASCII)
//! - **Arcam:** Arcam IP Control (TCP port `50000`, binary)
//! - **NAD:** BluOS / NAD TCP/IP Control

use crate::avr_raw::{self, RawAvrSaved, RawBypassOptions};
use crate::coreelec_sweep::{ReceiverReadOnlyMeta, query_receiver_readonly};
use avrcal_denon::{Denon, mv_from_db};
use serde::{Deserialize, Serialize};
use std::net::IpAddr;

/// Supported AVR / processor brand families for HDMI / Kodi measurement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AvrBrand {
    #[default]
    DenonMarantz,
    Arcam,
    Yamaha,
    Pioneer,
    Onkyo,
    Integra,
    Anthem,
    Nad,
    Generic,
}

impl AvrBrand {
    /// Human-readable brand label for UI and metadata.
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::DenonMarantz => "Denon / Marantz",
            Self::Arcam => "Arcam",
            Self::Yamaha => "Yamaha",
            Self::Pioneer => "Pioneer",
            Self::Onkyo => "Onkyo",
            Self::Integra => "Integra",
            Self::Anthem => "Anthem",
            Self::Nad => "NAD",
            Self::Generic => "Other AVR",
        }
    }

    /// Network control protocol associated with this brand family.
    pub const fn control_protocol(self) -> &'static str {
        match self {
            Self::DenonMarantz => "Denon/Marantz Telnet + Web",
            Self::Arcam => "Arcam IP Control (TCP 50000)",
            Self::Yamaha => "Yamaha YXC (HTTP JSON)",
            Self::Pioneer | Self::Onkyo | Self::Integra => "eISCP (TCP 60128)",
            Self::Anthem => "Anthem IP Control (TCP 14999)",
            Self::Nad => "NAD / BluOS IP Control",
            Self::Generic => "Manual (HDMI / Kodi only)",
        }
    }

    /// Whether IMPULSE currently implements automated network volume + raw EQ bypass
    /// for this brand. Brands returning `false` run cleanly in manual AVR mode over
    /// HDMI / Kodi until their network control driver is implemented.
    pub const fn supports_auto_control(self) -> bool {
        matches!(self, Self::DenonMarantz)
    }
}

/// Capabilities exposed by an active [`AvrBackend`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AvrCapabilities {
    /// Can read and temporarily set master volume for automated level checks.
    pub auto_volume: bool,
    /// Can automatically bypass and restore room EQ, bass management, trims, and distances.
    pub auto_raw_bypass: bool,
    /// Can query read-only status metadata (preset, EQ mode, volume) before sweeps.
    pub readonly_status: bool,
}

/// Saved volume guard returned by [`AvrBackend::set_master_volume`].
pub struct VolumeGuard {
    denon: Denon,
    saved_mv: String,
}

impl VolumeGuard {
    pub fn saved_label(&self) -> String {
        format!("MV{}", self.saved_mv)
    }

    /// Change AVR master volume while keeping the original saved volume for final restore.
    pub async fn update_volume(&self, target_db: f64, mut on_log: impl FnMut(String)) -> Result<(), String> {
        let target_mv = mv_from_db(target_db)
            .ok_or_else(|| format!("invalid AVR volume {target_db} dB (0.5 dB steps, -80..+18 dB)"))?;
        on_log(format!("AVR {}: setting master volume to {target_db:.1} dB (MV{target_mv})", self.denon.host));
        self.denon
            .set_master_volume_verified(&target_mv)
            .await
            .map_err(|e| format!("AVR {}: setting master volume {target_db:.1} dB: {e}", self.denon.host))
    }

    pub async fn restore(self) -> Result<(), String> {
        self.denon
            .set_master_volume_verified(&self.saved_mv)
            .await
            .map_err(|e| format!("master volume MV{}: {e}", self.saved_mv))
    }
}

/// Active AVR control backend selected for a Kodi measurement session.
#[derive(Debug, Clone)]
pub enum AvrBackend {
    /// Full Denon / Marantz Telnet (`:23`) + Web Setup (`:11080`) automation.
    DenonMarantz { host: IpAddr },
    /// Brand-agnostic manual AVR mode (no network control commands are sent).
    /// Future per-brand drivers (eISCP, YXC, Anthem, Arcam, NAD) plug in as
    /// additional variants here.
    Manual { brand: AvrBrand, host: Option<IpAddr> },
}

impl AvrBackend {
    /// Build the appropriate AVR backend for `brand` and optional `host`.
    pub fn from_config(brand: AvrBrand, host: Option<IpAddr>) -> Self {
        match (brand, host) {
            (AvrBrand::DenonMarantz, Some(ip)) => Self::DenonMarantz { host: ip },
            _ => Self::Manual { brand, host },
        }
    }

    pub fn brand(&self) -> AvrBrand {
        match self {
            Self::DenonMarantz { .. } => AvrBrand::DenonMarantz,
            Self::Manual { brand, .. } => *brand,
        }
    }

    pub fn host(&self) -> Option<IpAddr> {
        match self {
            Self::DenonMarantz { host } => Some(*host),
            Self::Manual { host, .. } => *host,
        }
    }

    pub fn capabilities(&self) -> AvrCapabilities {
        match self {
            Self::DenonMarantz { .. } => AvrCapabilities {
                auto_volume: true,
                auto_raw_bypass: true,
                readonly_status: true,
            },
            Self::Manual { .. } => AvrCapabilities::default(),
        }
    }

    /// Read-only status snapshot before playback (`None` in manual mode).
    pub async fn query_readonly(&self) -> Option<ReceiverReadOnlyMeta> {
        match self {
            Self::DenonMarantz { host } => Some(query_receiver_readonly(*host).await),
            Self::Manual { .. } => None,
        }
    }

    /// Temporarily set master volume in dB, returning a guard to restore it.
    pub async fn set_master_volume(
        &self,
        target_db: f64,
        mut on_log: impl FnMut(String),
    ) -> Result<Option<VolumeGuard>, String> {
        match self {
            Self::DenonMarantz { host } => {
                let target_mv = mv_from_db(target_db)
                    .ok_or_else(|| format!("invalid AVR volume {target_db} dB (0.5 dB steps, -80..+18 dB)"))?;
                let denon = Denon::new(host.to_string());
                let saved_mv = denon
                    .master_volume()
                    .await
                    .map_err(|e| format!("AVR {host}: reading master volume before sweep: {e}"))?;
                on_log(format!("AVR {host}: setting master volume to {target_db:.1} dB (MV{target_mv})"));
                if let Err(e) = denon.set_master_volume_verified(&target_mv).await {
                    let _ = denon.set_master_volume_verified(&saved_mv).await;
                    return Err(format!("AVR {host}: setting master volume {target_db:.1} dB: {e}"));
                }
                Ok(Some(VolumeGuard { denon, saved_mv }))
            }
            Self::Manual { .. } => Ok(None),
        }
    }

    /// Bypass AVR EQ, bass management, trims, and distances for a raw measurement.
    /// In manual mode this is a no-op that logs a reminder for the user.
    pub async fn prepare_raw(
        &self,
        opts: RawBypassOptions,
        mut on_log: impl FnMut(String),
    ) -> Result<Option<(IpAddr, RawAvrSaved)>, String> {
        match self {
            Self::DenonMarantz { host } => {
                let denon = Denon::new(host.to_string());
                on_log(format!("AVR {host}: preparing raw state (held until session ends)"));
                let saved = avr_raw::prepare(&denon, opts, on_log).await?;
                Ok(Some((*host, saved)))
            }
            Self::Manual { brand, .. } => {
                on_log(format!(
                    "{}: manual AVR mode — ensure Room EQ is off / Pure Direct is enabled and set listening volume on the AVR",
                    brand.display_name(),
                ));
                Ok(None)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backend_capabilities_reflect_brand_and_host() {
        let ip: IpAddr = "192.168.1.87".parse().unwrap();
        let dm = AvrBackend::from_config(AvrBrand::DenonMarantz, Some(ip));
        assert!(dm.capabilities().auto_volume);
        assert!(dm.capabilities().auto_raw_bypass);
        assert!(dm.capabilities().readonly_status);

        // Denon without IP falls back cleanly to manual.
        let dm_no_ip = AvrBackend::from_config(AvrBrand::DenonMarantz, None);
        assert!(!dm_no_ip.capabilities().auto_volume);
        assert!(!dm_no_ip.capabilities().auto_raw_bypass);

        // Stubbed brands run cleanly in manual mode even if an IP is given.
        for brand in [
            AvrBrand::Arcam,
            AvrBrand::Yamaha,
            AvrBrand::Pioneer,
            AvrBrand::Onkyo,
            AvrBrand::Integra,
            AvrBrand::Anthem,
            AvrBrand::Nad,
            AvrBrand::Generic,
        ] {
            let b = AvrBackend::from_config(brand, Some(ip));
            assert!(!b.capabilities().auto_volume, "{brand:?} should be manual");
            assert!(!b.capabilities().auto_raw_bypass, "{brand:?} should be manual");
            assert_eq!(b.brand(), brand);
        }
    }
}
