//! The receiver's bass management and channel trims (Denon/Marantz telnet):
//! crossovers, subwoofer mode, the LFE low-pass and the per-speaker level
//! trims. A clean measurement switches them off (every speaker full band,
//! subwoofer LFE only, LFE low-pass at its top, every trim 0 dB) so each slot
//! is that speaker alone; the saved values are written back after.
//!
//! Commands, confirmed on an AVR-X3800H: `SSCFR ?` lists `SSCFR<ch> <Hz|FUL>`
//! ending in `SSCFR END`; `SSCFR<ch> FUL` / `SSCFR<ch> 080` set one channel;
//! `SSSWO ?` / `SSSWO LFE` / `SSSWO L+M`; `SSLFL ?` / `SSLFL 250`;
//! `SSLEV ?` lists `SSLEV<ch> <level>` (50 = 0 dB, 435 = -6.5 dB) ending in
//! `SSLEV END`. Other
//! speakers accept full band only while the fronts are full band (otherwise
//! the receiver clamps them to 40 Hz), so the order of writes matters.

use avrcal_denon::Denon;
use serde::Serialize;
use std::collections::BTreeMap;
use std::time::Duration;

/// Full band crossover.
pub const FULL_BAND: &str = "FUL";
/// Write/read-back passes before giving up.
const PASSES: usize = 4;
/// The front speakers' crossover key.
pub const FRONTS: &str = "SSCFRFRO";
/// Subwoofer mode: LFE only (mains keep their own bass).
pub const SW_LFE_ONLY: &str = "LFE";
/// LFE low-pass at its highest setting.
pub const LFE_LPF_MAX: &str = "250";
/// Channel trim of 0 dB.
pub const TRIM_ZERO: &str = "50";

/// The bass management settings, as the receiver reported them.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BassSettings {
    /// `SSCFR<ch>` -> crossover ("080", "FUL", ...).
    pub crossovers: BTreeMap<String, String>,
    /// `SSSWO` value ("L+M", "LFE").
    pub sw_mode: String,
    /// `SSLFL` value (Hz, e.g. "120").
    pub lfe_lpf: String,
    /// `SSLEV<ch>` -> trim ("50" = 0 dB).
    pub levels: BTreeMap<String, String>,
}

impl BassSettings {
    /// The settings for a clean measurement.
    pub fn clean(&self) -> Self {
        Self {
            crossovers: self.crossovers.keys().map(|k| (k.clone(), FULL_BAND.to_string())).collect(),
            sw_mode: SW_LFE_ONLY.into(),
            lfe_lpf: LFE_LPF_MAX.into(),
            levels: self.levels.keys().map(|k| (k.clone(), TRIM_ZERO.to_string())).collect(),
        }
    }
}

fn err(e: avrcal_denon::Error) -> String {
    e.to_string()
}

/// Lines of a query reply starting with `prefix` (retried: telnet replies can
/// be partial). `end`: a terminator line that must be present.
async fn lines(d: &Denon, query: &str, prefix: &str, end: Option<&str>) -> Result<Vec<String>, String> {
    for attempt in 0..6 {
        if attempt > 0 {
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
        let got = d.command(query).await.map_err(err)?;
        let complete = end.is_none_or(|e| got.iter().any(|l| l == e));
        let wanted: Vec<String> = got.into_iter().filter(|l| l.starts_with(prefix) && Some(l.as_str()) != end).collect();
        if complete && !wanted.is_empty() {
            return Ok(wanted);
        }
    }
    Err(format!("no complete reply to {query:?}"))
}

/// Read the current bass management settings.
pub async fn read(d: &Denon) -> Result<BassSettings, String> {
    let mut crossovers = BTreeMap::new();
    for l in lines(d, "SSCFR ?", "SSCFR", Some("SSCFR END")).await? {
        if let Some((k, v)) = l.split_once(' ') {
            crossovers.insert(k.to_string(), v.to_string());
        }
    }
    let one = |l: Vec<String>, prefix: &str| -> Result<String, String> {
        l.first()
            .and_then(|l| l.strip_prefix(prefix))
            .map(|v| v.trim().to_string())
            .ok_or_else(|| format!("no {prefix} value"))
    };
    let sw_mode = one(lines(d, "SSSWO ?", "SSSWO", None).await?, "SSSWO")?;
    let lfe_lpf = one(lines(d, "SSLFL ?", "SSLFL", None).await?, "SSLFL")?;
    let mut levels = BTreeMap::new();
    for l in lines(d, "SSLEV ?", "SSLEV", Some("SSLEV END")).await? {
        if let Some((k, v)) = l.split_once(' ') {
            levels.insert(k.to_string(), v.to_string());
        }
    }
    Ok(BassSettings { crossovers, sw_mode, lfe_lpf, levels })
}

/// Write `target` (only what differs from `current`) and check every value
/// by reading the settings back.
pub async fn write(d: &Denon, current: &BassSettings, target: &BassSettings) -> Result<(), String> {
    // The receiver allows other speakers full band only while the fronts are
    // full band (otherwise it clamps them to 40 Hz): fronts first when going
    // to full band, last when coming back to a crossover.
    let fronts_full = target.crossovers.get(FRONTS).map(String::as_str) == Some(FULL_BAND);
    let mut order: Vec<&String> = target.crossovers.keys().filter(|k| k.as_str() != FRONTS).collect();
    if let Some((k, _)) = target.crossovers.get_key_value(FRONTS) {
        if fronts_full { order.insert(0, k) } else { order.push(k) }
    }
    // Some speakers depend on others (surround back on the surrounds, ...):
    // write what differs, read back, and write again what did not stick, so a
    // dependency chain of any length settles within a few passes.
    // Use a shorter quiet window on blind writes (we verify every value via `read(d)` after).
    let writer = Denon {
        host: d.host.clone(),
        port: d.port,
        quiet: d.quiet.min(Duration::from_millis(120)),
        max_wait: d.max_wait.min(Duration::from_millis(600)),
    };
    let mut now = current.clone();
    for _pass in 0..PASSES {
        let mut wrote = false;
        for k in &order {
            let v = &target.crossovers[*k];
            if now.crossovers.get(*k) != Some(v) {
                writer.command(&format!("{k} {v}")).await.map_err(err)?;
                wrote = true;
            }
        }
        if now.sw_mode != target.sw_mode {
            writer.command(&format!("SSSWO {}", target.sw_mode)).await.map_err(err)?;
            wrote = true;
        }
        if now.lfe_lpf != target.lfe_lpf {
            writer.command(&format!("SSLFL {}", target.lfe_lpf)).await.map_err(err)?;
            wrote = true;
        }
        for (k, v) in &target.levels {
            if now.levels.get(k) != Some(v) {
                writer.command(&format!("{k} {v}")).await.map_err(err)?;
                wrote = true;
            }
        }
        if !wrote {
            break;
        }
        now = read(d).await?;
    }
    let mut wrong = Vec::new();
    for (k, v) in &target.crossovers {
        if now.crossovers.get(k) != Some(v) {
            wrong.push(format!("{k} is {:?}, expected {v}", now.crossovers.get(k)));
        }
    }
    if now.sw_mode != target.sw_mode {
        wrong.push(format!("SSSWO is {}, expected {}", now.sw_mode, target.sw_mode));
    }
    if now.lfe_lpf != target.lfe_lpf {
        wrong.push(format!("SSLFL is {}, expected {}", now.lfe_lpf, target.lfe_lpf));
    }
    for (k, v) in &target.levels {
        if now.levels.get(k) != Some(v) {
            wrong.push(format!("{k} is {:?}, expected {v}", now.levels.get(k)));
        }
    }
    if wrong.is_empty() { Ok(()) } else { Err(format!("speaker settings did not read back: {}", wrong.join("; "))) }
}
