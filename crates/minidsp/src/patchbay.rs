//! Multi-device MiniDSP channel patchbay, safety guards, raw-mode preparation,
//! and per-output solo sweep planner.
//!
//! Designed around three core safety invariants:
//! 1. **Write-only hardware awareness:** MiniDSP 2x4 HD / Flex cannot read back
//!    PEQ, delay, crossover, or compressor blocks, so destructive preset writes
//!    require an explicit user-selected target preset AND confirmation.
//! 2. **Protection preservation:** Output compressors/limiters, crossovers, and
//!    input PEQs (used by `ezbeq`) are **preserved untouched by default** and
//!    enforced in [`validate_config_update`].
//! 3. **Multi-MiniDSP support:** A rig can span multiple USB MiniDSPs on one
//!    `minidsp-rs` server AND/OR multiple `minidsp-rs` hosts (e.g., 4+ subs on
//!    one unit and mains/surrounds on another).

use crate::client::{MiniDspClient, MiniDspError};
use crate::types::{
    ConfigUpdate, DEFAULT_PORT, FirUpdate, InputUpdate, MasterStatus, OutputUpdate, PeqUpdate, RoutingEntry,
    WireDuration,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// How IMPULSE prepares a MiniDSP before raw room sweeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub enum RawPrepMode {
    /// Safest default: never clears or bypasses any DSP block; only mutes/unmutes
    /// outputs to isolate each mapped speaker/sub during sweeps, then restores mutes.
    #[default]
    MuteSoloOnly,
    /// Switches to `target_preset` (must be explicitly confirmed by the user),
    /// zeros output gain/delay/invert and bypasses output PEQ & FIR on mapped outputs,
    /// while still respecting `preserve_compressors`, `preserve_crossovers`, and
    /// `preserve_input_peq`. Switches back to the previous preset when finished.
    PrepareDedicatedPreset,
}

/// Safety guards enforced on every write to a MiniDSP unit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
pub struct MiniDspSafetyPolicy {
    /// Never touch `inputs[*].peq` (keeps `ezbeq` movie BEQ untouched). Default: `true`.
    #[serde(default = "default_true")]
    pub preserve_input_peq: bool,
    /// Never touch or bypass `outputs[*].compressor` (keeps subwoofer limiters intact). Default: `true`.
    #[serde(default = "default_true")]
    pub preserve_compressors: bool,
    /// Never touch or bypass `outputs[*].crossover` (protects active tweeters & ported subs). Default: `true`.
    #[serde(default = "default_true")]
    pub preserve_crossovers: bool,
    /// Explicit user-selected preset index (`0..=3`, displayed as Slot 1..4).
    /// `None` keeps whichever preset is currently active.
    #[serde(default)]
    pub target_preset: Option<u8>,
    /// Explicit user confirmation that writing/clearing `target_preset` will
    /// overwrite DSP blocks on that slot (2x4 HD cannot read back previous values).
    #[serde(default)]
    pub confirm_overwrite_preset: bool,
    /// How raw measurement handles DSP blocks on this MiniDSP.
    #[serde(default)]
    pub raw_prep_mode: RawPrepMode,
}

const fn default_true() -> bool {
    true
}

impl Default for MiniDspSafetyPolicy {
    fn default() -> Self {
        Self {
            preserve_input_peq: true,
            preserve_compressors: true,
            preserve_crossovers: true,
            target_preset: None,
            confirm_overwrite_preset: false,
            raw_prep_mode: RawPrepMode::MuteSoloOnly,
        }
    }
}

/// One physical output channel on a MiniDSP unit mapped into the room layout.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ts_rs::TS)]
pub struct MappedOutput {
    /// 0-based MiniDSP output channel (`0..3` on 2x4 HD).
    pub output_index: usize,
    /// Channel label recorded in the `MeasurementSet` (e.g. `"SW1"`, `"SW2"`, `"FL"`, `"FL_LF"`).
    pub label: String,
    /// AVR / HDMI channel that feeds this output (e.g. `"SW1"`, `"FL"`, `"FR"`, `"SLA"`).
    pub source_channel: String,
    /// Optional 0-based MiniDSP input channel feeding this output (used if routing is written).
    #[serde(default)]
    pub input_index: Option<usize>,
    /// Initial output gain (dB) applied when preparing a spare preset for measurement (default `0.0`).
    #[serde(default)]
    pub gain_db: f32,
    /// Whether to sweep this output with the microphone (`false` for tactile transducers/shakers
    /// or unused outputs, which will be muted during measurement).
    #[serde(default = "default_true")]
    pub measure: bool,
    /// Marks this output as driver-protected (e.g. active tweeter or ported sub with limiter/HPF).
    #[serde(default = "default_true")]
    pub protected: bool,
}

/// One crosspoint in a MiniDSP's `N × M` routing matrix (`input_index -> output_index`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ts_rs::TS)]
pub struct MatrixLink {
    pub input_index: usize,
    pub output_index: usize,
    pub enabled: bool,
    #[serde(default)]
    pub gain_db: f32,
}

/// One configured MiniDSP device in the user's signal chain.
/// Supports 1..N attached MiniDSPs on a `minidsp-rs` host (`device_index` 0..N),
/// full `N × M` input-to-output routing matrices, and per-unit safety policies.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ts_rs::TS)]
pub struct MiniDspUnitConfig {
    /// Unique client-assigned unit ID (e.g. `"192.168.1.100:5380#0"`).
    pub id: String,
    /// Friendly display name (e.g. `"2x4HD #1"`).
    pub name: String,
    pub host: String,
    #[serde(default = "default_port")]
    pub port: u16,
    #[serde(default)]
    pub device_index: usize,
    #[serde(default = "default_peq_bands")]
    pub output_peq_bands: usize,
    /// Optional target MiniDSP Master Volume (dB, `-127.5..=0.0`) during measurement.
    /// Global across presets; original hardware volume is saved and restored when done.
    #[serde(default)]
    pub master_volume_db: Option<f32>,
    #[serde(default)]
    pub safety: MiniDspSafetyPolicy,
    /// AVR channel feeding each MiniDSP input (`0..N`); `None` = unused input.
    #[serde(default)]
    pub input_channels: Vec<Option<String>>,
    /// Full `N × M` routing matrix crosspoints (supports 1-to-1, 1-to-many fan-out, and many-to-1 summing).
    #[serde(default)]
    pub routing: Vec<MatrixLink>,
    #[serde(default)]
    pub outputs: Vec<MappedOutput>,
}

const fn default_port() -> u16 {
    DEFAULT_PORT
}

const fn default_peq_bands() -> usize {
    10
}

impl MiniDspUnitConfig {
    pub fn client(&self) -> MiniDspClient {
        MiniDspClient::new(self.host.clone(), self.port)
    }
}

/// Canonicalize LFE / SW channel names so `"LFE"` and `"SW1"` match cleanly.
pub fn normalize_source_channel(ch: &str) -> String {
    let up = ch.trim().to_ascii_uppercase();
    if up == "LFE" || up == "SUB" || up == "SW" {
        "SW1".to_string()
    } else {
        up
    }
}

/// Enforce [`MiniDspSafetyPolicy`] on any outgoing [`ConfigUpdate`].
/// Call this before every non-mute write so protection guards cannot be bypassed.
pub fn validate_config_update(cfg: &ConfigUpdate, policy: &MiniDspSafetyPolicy) -> Result<(), MiniDspError> {
    if policy.preserve_input_peq && cfg.inputs.iter().any(|i| !i.peq.is_empty()) {
        return Err(MiniDspError::SafetyBlocked(
            "input PEQ modification blocked (preserve_input_peq is enabled)".into(),
        ));
    }
    if policy.preserve_compressors && cfg.outputs.iter().any(|o| o.compressor.is_some()) {
        return Err(MiniDspError::SafetyBlocked(
            "output compressor/limiter modification blocked (preserve_compressors is enabled)".into(),
        ));
    }
    if policy.preserve_crossovers && cfg.outputs.iter().any(|o| !o.crossover.is_empty()) {
        return Err(MiniDspError::SafetyBlocked(
            "output crossover modification blocked (preserve_crossovers is enabled)".into(),
        ));
    }
    Ok(())
}

/// Build the raw-measurement preparation payload for a single MiniDSP unit.
/// Returns `Ok(None)` in [`RawPrepMode::MuteSoloOnly`] (no DSP blocks touched).
pub fn build_raw_prep_update(unit: &MiniDspUnitConfig) -> Result<Option<ConfigUpdate>, MiniDspError> {
    let target_vol = unit.master_volume_db.filter(|v| v.is_finite()).map(|v| v.clamp(-127.5, 0.0));
    match unit.safety.raw_prep_mode {
        RawPrepMode::MuteSoloOnly => {
            if unit.safety.target_preset.is_some() || target_vol.is_some() {
                Ok(Some(ConfigUpdate {
                    master_status: Some(MasterStatus {
                        preset: unit.safety.target_preset,
                        volume: target_vol,
                        ..Default::default()
                    }),
                    inputs: Vec::new(),
                    outputs: Vec::new(),
                }))
            } else {
                Ok(None)
            }
        }
        RawPrepMode::PrepareDedicatedPreset => {
            let preset = unit.safety.target_preset.ok_or_else(|| {
                MiniDspError::SafetyBlocked(format!(
                    "{}: PrepareDedicatedPreset requires an explicit target_preset slot (1–4)",
                    unit.name
                ))
            })?;
            if !unit.safety.confirm_overwrite_preset {
                return Err(MiniDspError::SafetyBlocked(format!(
                    "{}: overwriting Preset {} requires explicit user confirmation (MiniDSP hardware cannot back up previous settings)",
                    unit.name,
                    preset + 1
                )));
            }

            let mut outputs = Vec::new();
            let mut routing_by_in: BTreeMap<usize, Vec<RoutingEntry>> = BTreeMap::new();

            for m in &unit.outputs {
                if !m.measure {
                    // Mute unmeasured outputs (e.g. shakers) without altering their DSP blocks.
                    outputs.push(OutputUpdate { index: m.output_index, mute: Some(true), ..Default::default() });
                    continue;
                }
                let peqs = (0..unit.output_peq_bands)
                    .map(|idx| PeqUpdate { index: idx, bypass: Some(true), coeff: None })
                    .collect();

                // Bypass output crossovers & compressors only when the policy does not preserve them.
                let crossover = if !unit.safety.preserve_crossovers {
                    vec![
                        crate::types::CrossoverUpdate { index: 0, bypass: Some(true), coeff: Vec::new() },
                        crate::types::CrossoverUpdate { index: 1, bypass: Some(true), coeff: Vec::new() },
                    ]
                } else {
                    Vec::new()
                };

                let compressor = if !unit.safety.preserve_compressors {
                    Some(crate::types::CompressorUpdate { bypass: Some(true), ..Default::default() })
                } else {
                    None
                };

                outputs.push(OutputUpdate {
                    index: m.output_index,
                    gain: Some(m.gain_db.clamp(-72.0, 12.0)),
                    mute: Some(false),
                    invert: Some(false),
                    delay: Some(WireDuration::from_millis_f64(0.0)),
                    peq: peqs,
                    crossover,
                    compressor,
                    fir: Some(FirUpdate { bypass: Some(true), coefficients: None }),
                });

                if unit.routing.is_empty()
                    && let Some(in_idx) = m.input_index
                {
                    routing_by_in.entry(in_idx).or_default().push(RoutingEntry {
                        index: m.output_index,
                        gain: Some(0.0),
                        mute: Some(false),
                    });
                }
            }

            // When an explicit N×M routing matrix is provided, write EVERY crosspoint
            // (enabling active links and explicitly muting inactive links so stale
            // hardware routing on the target preset cannot leak signal).
            for link in &unit.routing {
                routing_by_in.entry(link.input_index).or_default().push(RoutingEntry {
                    index: link.output_index,
                    gain: Some(link.gain_db),
                    mute: Some(!link.enabled),
                });
            }

            let inputs = routing_by_in
                .into_iter()
                .map(|(idx, routing)| {
                    let peq = if !unit.safety.preserve_input_peq {
                        (0..unit.output_peq_bands)
                            .map(|band| PeqUpdate { index: band, bypass: Some(true), coeff: None })
                            .collect()
                    } else {
                        Vec::new()
                    };
                    InputUpdate { index: idx, peq, routing, ..Default::default() }
                })
                .collect();

            let update = ConfigUpdate {
                master_status: Some(MasterStatus { preset: Some(preset), volume: target_vol, ..Default::default() }),
                inputs,
                outputs,
            };
            validate_config_update(&update, &unit.safety)?;
            Ok(Some(update))
        }
    }
}

/// One isolated output target to capture in a solo sweep pass.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SoloTarget {
    pub unit_id: String,
    pub output_index: usize,
    pub label: String,
    pub source_channel: String,
}

/// Complete multi-MiniDSP solo plan for a Kodi measurement session.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SoloPlan {
    /// AVR/HDMI source channels that fan out to 2+ measured MiniDSP outputs
    /// (or have a single renamed output + unmeasured siblings like a shaker)
    /// and therefore require per-output solo passes.
    pub solo_targets: Vec<SoloTarget>,
    /// Source channels handled by `solo_targets` (so the main pass can mute them
    /// or skip duplicating them, then merge the solo IRs into the same `MeasurementSet`).
    pub soloed_source_channels: Vec<String>,
}

/// Compute which outputs across 1..N configured MiniDSPs need per-output solo passes.
pub fn build_solo_plan(units: &[MiniDspUnitConfig]) -> SoloPlan {
    let mut by_source: BTreeMap<String, Vec<SoloTarget>> = BTreeMap::new();
    let mut has_unmeasured_sibling: BTreeMap<String, bool> = BTreeMap::new();

    for unit in units {
        for out in &unit.outputs {
            let src = normalize_source_channel(&out.source_channel);
            if src.is_empty() {
                continue;
            }
            if out.measure {
                by_source.entry(src).or_default().push(SoloTarget {
                    unit_id: unit.id.clone(),
                    output_index: out.output_index,
                    label: out.label.clone(),
                    source_channel: normalize_source_channel(&out.source_channel),
                });
            } else {
                has_unmeasured_sibling.insert(src, true);
            }
        }
    }

    let mut plan = SoloPlan::default();
    for (src, targets) in by_source {
        let renamed = targets.len() == 1 && normalize_source_channel(&targets[0].label) != src;
        let has_shaker = has_unmeasured_sibling.get(&src).copied().unwrap_or(false);
        if targets.len() > 1 || renamed || has_shaker {
            plan.soloed_source_channels.push(src);
            plan.solo_targets.extend(targets);
        }
    }
    plan
}

/// Build per-unit mute updates to solo ONE target output while muting every other
/// MiniDSP output fed by the same `source_channel` (plus all unmeasured outputs).
pub fn build_solo_mute_updates(
    units: &[MiniDspUnitConfig],
    active: &SoloTarget,
) -> Vec<(String, ConfigUpdate)> {
    let mut updates = Vec::new();
    for unit in units {
        let mut outs = Vec::new();
        for o in &unit.outputs {
            let same_source = normalize_source_channel(&o.source_channel) == active.source_channel;
            if !o.measure {
                outs.push(OutputUpdate { index: o.output_index, mute: Some(true), ..Default::default() });
            } else if same_source {
                let is_active = unit.id == active.unit_id && o.output_index == active.output_index;
                outs.push(OutputUpdate { index: o.output_index, mute: Some(!is_active), ..Default::default() });
            }
        }
        if !outs.is_empty() {
            updates.push((unit.id.clone(), ConfigUpdate { master_status: None, inputs: Vec::new(), outputs: outs }));
        }
    }
    updates
}

/// Build per-unit mute updates for the level-check probe:
/// mutes unmeasured outputs (e.g. bass shakers or unused outputs) and unmutes
/// measured outputs so level checks never shake the room or get blocked by a stale mute.
pub fn build_level_check_mute_updates(
    units: &[MiniDspUnitConfig],
) -> Vec<(String, ConfigUpdate)> {
    let mut updates = Vec::new();
    for unit in units {
        let outs: Vec<OutputUpdate> = unit
            .outputs
            .iter()
            .map(|o| OutputUpdate { index: o.output_index, mute: Some(!o.measure), ..Default::default() })
            .collect();
        if !outs.is_empty() {
            updates.push((unit.id.clone(), ConfigUpdate { master_status: None, inputs: Vec::new(), outputs: outs }));
        }
    }
    updates
}

/// Build per-unit updates that unmute only measured outputs (`measure == true`),
/// leaving unmeasured outputs (such as bass shakers or unused channels) muted.
pub fn build_unmute_measured_updates(
    units: &[MiniDspUnitConfig],
) -> Vec<(String, ConfigUpdate)> {
    let mut updates = Vec::new();
    for unit in units {
        let outs: Vec<OutputUpdate> = unit
            .outputs
            .iter()
            .filter(|o| o.measure)
            .map(|o| OutputUpdate { index: o.output_index, mute: Some(false), ..Default::default() })
            .collect();
        if !outs.is_empty() {
            updates.push((unit.id.clone(), ConfigUpdate { master_status: None, inputs: Vec::new(), outputs: outs }));
        }
    }
    updates
}

/// Build per-unit mute updates for the main (non-solo) sweep pass:
/// unmutes all non-solo measured outputs and mutes unmeasured outputs (e.g. shakers)
/// and soloed source channels (so soloed subs don't fire twice).
pub fn build_main_pass_mute_updates(
    units: &[MiniDspUnitConfig],
    soloed_sources: &[String],
) -> Vec<(String, ConfigUpdate)> {
    let mut updates = Vec::new();
    for unit in units {
        let mut outs = Vec::new();
        for o in &unit.outputs {
            let src = normalize_source_channel(&o.source_channel);
            let mute = !o.measure || soloed_sources.contains(&src);
            outs.push(OutputUpdate { index: o.output_index, mute: Some(mute), ..Default::default() });
        }
        if !outs.is_empty() {
            updates.push((unit.id.clone(), ConfigUpdate { master_status: None, inputs: Vec::new(), outputs: outs }));
        }
    }
    updates
}

/// Saved live state for one MiniDSP unit so we always restore its original preset,
/// master volume, and mapped output mutes when a measurement session finishes or cancels.
#[derive(Debug, Clone)]
pub struct SavedMiniDspUnit {
    pub unit: MiniDspUnitConfig,
    pub original_preset: Option<u8>,
    pub original_volume: Option<f32>,
}

/// Prepare all configured MiniDSPs before measurement, saving each unit's original
/// preset and master volume. Rolls back any already-touched units on mid-flight error.
pub async fn prepare_units(
    units: &[MiniDspUnitConfig],
    mut on_log: impl FnMut(String),
) -> Result<Vec<SavedMiniDspUnit>, MiniDspError> {
    let mut saved = Vec::with_capacity(units.len());
    for unit in units {
        let client = unit.client();
        let st = client.status(unit.device_index).await?;
        let original_preset = st.master.preset;
        let original_volume = st.master.volume;
        on_log(format!(
            "MiniDSP {} ({}:{} #{}) connected: preset={} vol={} mute={}",
            unit.name,
            unit.host,
            unit.port,
            unit.device_index,
            original_preset.map(|p| (p + 1).to_string()).unwrap_or_else(|| "?".into()),
            original_volume.map(|v| format!("{v:.1} dB")).unwrap_or_else(|| "?".into()),
            st.master.mute.map(|m| m.to_string()).unwrap_or_else(|| "?".into()),
        ));

        if let Some(mut prep) = build_raw_prep_update(unit)? {
            // Skip redundant master-volume write when hardware is already at the requested level.
            if let Some(ms) = prep.master_status.as_mut()
                && let (Some(req_v), Some(cur_v)) = (ms.volume, original_volume)
                && (req_v - cur_v).abs() < 0.05
            {
                ms.volume = None;
            }
            let has_master = prep
                .master_status
                .as_ref()
                .is_some_and(|m| m.preset.is_some() || m.volume.is_some() || m.mute.is_some() || m.source.is_some() || m.dirac.is_some());
            if !has_master {
                prep.master_status = None;
            }
            if prep.master_status.is_some() || !prep.inputs.is_empty() || !prep.outputs.is_empty() {
                if let Err(e) = client.apply_config(unit.device_index, &prep).await {
                    let _ = restore_units(&saved).await;
                    return Err(e);
                }
                on_log(format!(
                    "MiniDSP {}: prepared {:?} (compressors={}, crossovers={}, input_peq={} preserved)",
                    unit.name,
                    unit.safety.raw_prep_mode,
                    unit.safety.preserve_compressors,
                    unit.safety.preserve_crossovers,
                    unit.safety.preserve_input_peq,
                ));
            }
        }

        saved.push(SavedMiniDspUnit { unit: unit.clone(), original_preset, original_volume });
    }
    Ok(saved)
}

/// Restore every MiniDSP unit's original active preset, master volume, and mutes.
///
/// When a spare preset was used (`target_preset != original_preset`), only
/// switches back to `original_preset` (plus original master volume if altered)
/// so the user's everyday preset mutes are never overwritten. When sweeping on
/// the active preset itself, unmutes only outputs marked `measure: true`
/// (leaving shakers / unused outputs untouched).
pub async fn restore_units(saved: &[SavedMiniDspUnit]) -> Result<(), String> {
    let mut errs = Vec::new();
    for entry in saved {
        let client = entry.unit.client();
        let switched_preset = entry.unit.safety.target_preset.is_some()
            && entry.original_preset.is_some()
            && entry.unit.safety.target_preset != entry.original_preset;
        // Always restore the captured original master volume (level-matching solo
        // sweeps may have temporarily adjusted Master Volume even without a static
        // `master_volume_db` override).
        let restore_vol = entry.original_volume;
        let outs: Vec<OutputUpdate> = if switched_preset {
            Vec::new()
        } else {
            entry
                .unit
                .outputs
                .iter()
                .filter(|o| o.measure)
                .map(|o| OutputUpdate { index: o.output_index, mute: Some(false), ..Default::default() })
                .collect()
        };
        let master_status = if entry.original_preset.is_some() || restore_vol.is_some() {
            Some(MasterStatus {
                preset: entry.original_preset,
                volume: restore_vol,
                ..Default::default()
            })
        } else {
            None
        };
        let restore_cfg = ConfigUpdate {
            master_status,
            inputs: Vec::new(),
            outputs: outs,
        };
        if restore_cfg.master_status.is_none() && restore_cfg.outputs.is_empty() {
            continue;
        }
        if let Err(e) = client.apply_config(entry.unit.device_index, &restore_cfg).await {
            errs.push(format!("{}: {e}", entry.unit.name));
        }
    }
    if errs.is_empty() { Ok(()) } else { Err(errs.join("; ")) }
}
