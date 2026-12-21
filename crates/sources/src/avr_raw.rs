//! Shared Denon/Marantz raw-measurement AVR preparation and restoration.
//!
//! Used by both [`crate::receiver_sweep`] (Dirac sweep + USB mic) and
//! [`crate::coreelec_sweep`] (`CoreelecMode::Raw`) so every raw measurement
//! bypasses the exact same set of AVR processing blocks and restores them
//! cleanly afterward (even on cancel or error):
//!
//! 1. Room EQ & dynamic DSP (`PSMULTEQ`, `PSDIRAC`, `PSDYNEQ`, `PSDYNVOL`,
//!    `PSDEH` Dialog Enhancer, `PSLOM` Loudness Mgmt, `PSDRC`, `PSCINEMA EQ.`,
//!    `PSGEQ`, `PSTONE CTRL`, `PSLFE`) — snapshotted before any write, disabled
//!    with read-back verification, and restored in dependency order.
//! 2. Optional sound mode switch to `MSDIRECT` (CoreELEC HDMI raw mode) so
//!    upmixers never bleed sweeps across speakers.
//! 3. Per-source Option -> Channel Level Adjust (`CV`) trims reset (`CVZRL`)
//!    and restored.
//! 4. Bass management (`SSCFR` Full Band, `SSSWO LFE`, `SSLFL 250`) and speaker
//!    setup trims (`SSLEV* 50`), read-back verified via [`crate::receiver_sweep::bass`].
//! 5. Speaker distances zeroed non-destructively via [`avrcal_denon_web::DenonWeb`]
//!    (port `11080`) with read-back verification, and restored to exact original
//!    values afterward (skipped cleanly on older AVRs without port `11080`).

use crate::receiver_sweep::bass::{self, BassSettings};
use avrcal_denon::Denon;
use avrcal_denon_web::{DenonWeb, speakers::Distances};
use std::net::IpAddr;
use std::time::Duration;

/// Options controlling which optional bypasses apply to a measurement source.
#[derive(Debug, Clone, Copy)]
pub struct RawBypassOptions {
    /// Switch sound mode to `MSDIRECT` (needed for HDMI playback over CoreELEC
    /// to prevent upmixing; not needed for Dirac internal `StartStimuli`).
    pub force_direct_sound_mode: bool,
    /// Disable `PSDIRAC` via telnet (enabled for CoreELEC Raw; for Dirac
    /// `ReceiverSweep`, Dirac's own gRPC `OperationMode` handles Dirac bypass).
    pub disable_dirac_telnet: bool,
}

/// Complete snapshot of AVR settings modified for a raw measurement.
#[derive(Debug, Clone)]
pub struct RawAvrSaved {
    pub bass: BassSettings,
    /// `(original_reply_line, off_command)` pairs for every `PS*` toggle turned off.
    pub ps_restores: Vec<(String, String)>,
    /// Non-zero per-source `CV<ch> <val>` trims to restore.
    pub cv_trims: Vec<String>,
    /// Original `MS...` sound mode if switched to `MSDIRECT`.
    pub sound_mode: Option<String>,
    /// Original speaker distances from Denon Web Setup (port 11080), if available.
    pub distances: Option<Distances>,
    /// AVR IP used for port-11080 Web Setup restore.
    pub web_ip: Option<IpAddr>,
}

/// Denon `PS*` DSP toggles that color frequency response, level, or dynamics:
/// `(query, prefix, off_cmd, is_dirac, required)`.
///
/// `required = true` toggles (Room EQ & Dynamic EQ/Vol) MUST read back off or
/// preparation aborts so we never silently measure through active room EQ.
/// `required = false` toggles (like `PSLOM` Dolby Loudness Mgmt or `PSDRC`,
/// which Denon locks when no Dolby bitstream is playing or in Direct mode) are
/// still disabled and restored whenever the AVR accepts them, and logged as
/// skipped when mode/signal-locked.
const RAW_PS_TOGGLES: &[(&str, &str, &str, bool, bool)] = &[
    ("PSMULTEQ: ?", "PSMULTEQ:", "PSMULTEQ:OFF", false, true),
    ("PSDIRAC ?", "PSDIRAC", "PSDIRAC OFF", true, true),
    ("PSDYNEQ ?", "PSDYNEQ", "PSDYNEQ OFF", false, true),
    ("PSDYNVOL ?", "PSDYNVOL", "PSDYNVOL OFF", false, true),
    ("PSDEH ?", "PSDEH", "PSDEH OFF", false, false),
    ("PSLOM ?", "PSLOM", "PSLOM OFF", false, false),
    ("PSDRC ?", "PSDRC", "PSDRC OFF", false, false),
    ("PSCINEMA EQ. ?", "PSCINEMA EQ.", "PSCINEMA EQ.OFF", false, false),
    ("PSGEQ ?", "PSGEQ", "PSGEQ OFF", false, false),
    ("PSTONE CTRL ?", "PSTONE CTRL", "PSTONE CTRL OFF", false, false),
    ("PSLFE ?", "PSLFE", "PSLFE 00", false, false),
];

fn ps_is_off(line: &str, off_cmd: &str) -> bool {
    line.eq_ignore_ascii_case(off_cmd) || line.ends_with("OFF") || (off_cmd.ends_with(" 00") && line.ends_with(" 00"))
}

fn probe_denon(d: &Denon) -> Denon {
    Denon {
        host: d.host.clone(),
        port: d.port,
        quiet: d.quiet.min(Duration::from_millis(180)),
        max_wait: d.max_wait.min(Duration::from_millis(600)),
    }
}

/// Query one optional `PS*` or `MS` status line quickly: returns `None` immediately
/// when the receiver gives an empty reply (unsupported command), only retrying once
/// if unsolicited lines arrived without the expected prefix.
async fn probe_line(d: &Denon, query: &str, prefix: &str) -> Option<String> {
    let fast = probe_denon(d);
    for attempt in 0..2 {
        let lines = fast.command(query).await.ok()?;
        if let Some(found) = lines.iter().rev().find(|l| l.starts_with(prefix)) {
            return Some(found.clone());
        }
        if lines.is_empty() || attempt == 1 {
            return None;
        }
        tokio::time::sleep(Duration::from_millis(80)).await;
    }
    None
}

async fn disable_ps_verified(d: &Denon, query: &str, prefix: &str, off_cmd: &str, attempts: usize) -> Result<Option<String>, String> {
    let Some(orig) = probe_line(d, query, prefix).await else {
        return Ok(None);
    };
    if ps_is_off(&orig, off_cmd) {
        return Ok(None);
    }
    for _ in 0..attempts.max(1) {
        let _ = d.command(off_cmd).await;
        tokio::time::sleep(Duration::from_millis(120)).await;
        if let Some(now) = probe_line(d, query, prefix).await
            && ps_is_off(&now, off_cmd)
        {
            return Ok(Some(orig));
        }
    }
    Err(format!("{off_cmd} did not read back off (was {orig})"))
}

fn sound_mode_restore_cmd(saved: &str) -> &str {
    match saved {
        "MSDIRECT" | "MSPURE DIRECT" | "MSSTEREO" | "MSAUTO" | "MSMCH STEREO" | "MSMOVIE" | "MSMUSIC" | "MSGAME" => saved,
        _ => "MSAUTO",
    }
}

/// Snapshot and disable AVR room EQ, dynamic DSP, bass management, trims, and
/// speaker distances (via port 11080 Web Setup when reachable). Rolls back on
/// any mid-flight failure.
pub async fn prepare(
    d: &Denon,
    opts: RawBypassOptions,
    mut on_log: impl FnMut(String),
) -> Result<RawAvrSaved, String> {
    let web_ip: Option<IpAddr> = d.host.parse().ok();
    let saved_bass = bass::read(d).await?;
    let mut ps_restores: Vec<(String, String)> = Vec::new();
    let mut cv_trims: Vec<String> = Vec::new();
    let mut sound_mode: Option<String> = None;
    let mut distances: Option<Distances> = None;

    // 1. Snapshot all active `PS*` DSP toggles BEFORE changing any (turning off
    //    `PSMULTEQ` auto-disables `PSDYNEQ`/`PSDYNVOL`), then turn each off
    //    with read-back verification.
    let mut active_ps: Vec<(&str, &str, &str, bool, String)> = Vec::new();
    for &(query, prefix, off_cmd, is_dirac, required) in RAW_PS_TOGGLES {
        if is_dirac && !opts.disable_dirac_telnet {
            continue;
        }
        if let Some(orig) = probe_line(d, query, prefix).await
            && !ps_is_off(&orig, off_cmd)
        {
            active_ps.push((query, prefix, off_cmd, required, orig));
        }
    }
    for (query, prefix, off_cmd, required, orig) in active_ps {
        match disable_ps_verified(d, query, prefix, off_cmd, if required { 3 } else { 1 }).await {
            Ok(_) => {
                on_log(format!("AVR {}: {orig} -> {off_cmd}", d.host));
                ps_restores.push((orig, off_cmd.to_string()));
            }
            Err(_) if !required => {
                on_log(format!("AVR {}: {off_cmd} ignored by AVR (mode/signal-locked; was {orig}) — continuing", d.host));
            }
            Err(e) => {
                let partial = RawAvrSaved { bass: saved_bass, ps_restores, cv_trims, sound_mode, distances, web_ip };
                let _ = restore(d, &partial).await;
                return Err(format!("disabling AVR DSP: {e}"));
            }
        }
    }

    // 2. Optional Direct sound mode so upmixers never bleed sweeps across channels.
    if opts.force_direct_sound_mode
        && let Some(ms) = probe_line(d, "MS?", "MS").await
        && ms != "MSDIRECT"
        && ms != "MSPURE DIRECT"
        && d.command("MSDIRECT").await.is_ok()
    {
        on_log(format!("AVR {}: {ms} -> MSDIRECT", d.host));
        sound_mode = Some(ms);
    }

    // 3. Reset any non-zero per-source Option -> Channel Level Adjust (`CV`) trims.
    if let Ok(lines) = probe_denon(d).command("CV?").await {
        for l in lines {
            if l.starts_with("CV") && l != "CVEND" && !l.ends_with(" 50") {
                cv_trims.push(l);
            }
        }
        if !cv_trims.is_empty() {
            let _ = d.command("CVZRL").await;
            on_log(format!("AVR {}: reset {} per-source CV trims -> 0 dB", d.host, cv_trims.len()));
        }
    }

    // 4. Disable bass management & speaker setup trims (read-back verified).
    let clean = saved_bass.clean();
    if let Err(e) = bass::write(d, &saved_bass, &clean).await {
        let partial = RawAvrSaved { bass: saved_bass, ps_restores, cv_trims, sound_mode, distances, web_ip };
        let _ = restore(d, &partial).await;
        return Err(format!("disabling AVR bass management: {e}"));
    }

    // 5. Zero speaker distances non-destructively via Denon Web Setup (port 11080) if reachable.
    if let Some(ip) = web_ip {
        let web = DenonWeb::new(ip);
        match web.distances().await {
            Ok(saved_dist) if !saved_dist.editable().is_empty() => {
                let zero = saved_dist.zeroed();
                if let Err(e) = web.write_distances_verified(&saved_dist, &zero).await {
                    let partial = RawAvrSaved {
                        bass: saved_bass,
                        ps_restores,
                        cv_trims,
                        sound_mode,
                        distances: Some(saved_dist),
                        web_ip,
                    };
                    let _ = restore(d, &partial).await;
                    return Err(format!("zeroing AVR speaker distances (port 11080): {e}"));
                }
                on_log(format!("AVR {ip}: zeroed {} speaker distances via port 11080", saved_dist.editable().len()));
                distances = Some(saved_dist);
            }
            Ok(_) => {}
            Err(e) if e.is_unavailable() => {
                on_log(format!("AVR {ip}: port 11080 Web Setup not available; speaker distances unchanged"));
            }
            Err(e) => {
                on_log(format!("AVR {ip}: reading speaker distances (port 11080) skipped: {e}"));
            }
        }
    }

    Ok(RawAvrSaved { bass: saved_bass, ps_restores, cv_trims, sound_mode, distances, web_ip })
}

/// Restore every AVR setting saved by [`prepare`] in safe dependency order.
pub async fn restore(d: &Denon, saved: &RawAvrSaved) -> Result<(), String> {
    let mut errs = Vec::new();

    if let (Some(saved_dist), Some(ip)) = (&saved.distances, saved.web_ip) {
        let web = DenonWeb::new(ip);
        match web.distances().await {
            Ok(now) => {
                if let Err(e) = web.write_distances_verified(&now, saved_dist).await {
                    errs.push(format!("distances: {e}"));
                }
            }
            Err(e) => errs.push(format!("reading distances to restore: {e}")),
        }
    }

    match bass::read(d).await {
        Ok(now) => {
            if let Err(e) = bass::write(d, &now, &saved.bass).await {
                errs.push(format!("bass/trims: {e}"));
            }
        }
        Err(e) => errs.push(format!("reading bass settings to restore: {e}")),
    }

    for cv in &saved.cv_trims {
        if let Err(e) = d.command(cv).await {
            errs.push(format!("{cv}: {e}"));
        }
    }

    if let Some(ms) = &saved.sound_mode {
        let cmd = sound_mode_restore_cmd(ms);
        if let Err(e) = d.command(cmd).await {
            errs.push(format!("{cmd}: {e}"));
        }
    }

    // Restore `PS*` in forward order so `PSMULTEQ` / `PSDIRAC` re-enable before
    // dependent flags like `PSDYNEQ` / `PSDYNVOL`.
    for (orig, _) in &saved.ps_restores {
        if let Err(e) = d.command(orig).await {
            errs.push(format!("{orig}: {e}"));
        } else {
            tokio::time::sleep(Duration::from_millis(120)).await;
        }
    }

    if errs.is_empty() { Ok(()) } else { Err(errs.join("; ")) }
}
