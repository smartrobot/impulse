//! Writing a slot (the structured, unsigned route verified on the X3800H).
//!
//! Upload (verified to store and read back):
//! 1. Preconditions: no active slot, filtering and measurement off, the
//!    target slot empty (or holding our own name when `replace_own` is set),
//!    slot capabilities matching the design, physical volume at the
//!    required value. Nothing is written if any check fails.
//! 2. Mute, `BeginFilterTransfer(SlotInfo)` with name, type name and
//!    description (optionally a UUID and creation time).
//! 3. `SetFilterChannelNames` (UNIMPLEMENTED tolerated).
//! 4. For every cell: `SetTransferCell`, then `SetFilterCell` once per rate
//!    variant (repeating one is rejected: "Cell has already been set").
//! 5. `SetFilterCommon` with the 39-tap factor-4 resampler, checked against
//!    the receiver's `RESAMPLE_FILTER` info.
//! 6. `SetInputGainDelay` per input. `SetFilterDesignInfo` is not sent
//!    (UNIMPLEMENTED on this firmware).
//! 7. `EndFilterTransfer(Index)`: consume progress to 1.0, require OK.
//! 8. Read the slot back; restore mute.
//!
//! On a failure after Begin, the slot is deleted only if it was empty before
//! and now reads back empty or with our name. Upload never activates: see
//! [`crate::activation`] for the verified activation order and restore.
//!
//! Precondition added from the activation tests: the sweep/export engine
//! must report 48 kHz (`GetLogSweepInfo(0)`); a failed export can leave it at
//! 32 kHz, after which exports fail until a HEOS module reboot.

use crate::design::{CellKind, DesignError, RATES, RESAMPLER_39, SlotDesign};
use avrcal_denon::Denon;
use avrcal_dirac::proto::{
    CellIndex, ChannelNames, Fir, FilterCommon, FilterInfoQuery, FilterType, GainDelay, Index, MrfirInfo,
    ResampleCoeffsCommon, ResampleStage, SlotInfo, Uuid, Void, filter_common, filter_info, resample_stage,
};
use avrcal_dirac::{Code, DiracClient, DiracError};
use serde::Serialize;
use std::collections::BTreeMap;
use std::time::Duration;
use thiserror::Error;
use tokio_stream::StreamExt;

#[derive(Debug, Error)]
pub enum UploadError {
    #[error("dirac: {0}")]
    Dirac(#[from] DiracError),
    #[error("denon: {0}")]
    Denon(String),
    #[error("design: {0}")]
    Design(#[from] DesignError),
    #[error("refused (nothing written): {0}")]
    Refused(String),
    #[error("{0}")]
    Failed(String),
}

#[derive(Debug, Clone)]
pub struct UploadOptions {
    /// Target slot index (0-2 on the X3800H).
    pub slot: i32,
    pub name: String,
    /// The receiver rejects some type names at activation ("Filter type name
    /// invalid"); "Dirac Live" allowed selection in the receiver tests.
    pub filter_type_name: String,
    pub description: String,
    /// Add a random UUID and a creation time (Unix seconds; the client's unit
    /// is unverified). Kept filtering enabled longer in one receiver test.
    pub identity_metadata: bool,
    /// Send `SetFilterChannelNames` with the speaker names.
    pub channel_names: bool,
    /// Overwrite the slot if it already holds a slot with exactly `name`.
    pub replace_own: bool,
    /// Physical `MV` that must be read before writing (the receiver tests used
    /// "00"); `None` skips the check.
    pub require_mv: Option<String>,
    /// Mute during the transfer and restore the previous mute state.
    pub mute: bool,
    /// Deadline for the EndFilterTransfer progress stream.
    pub commit_deadline: Duration,
}

impl UploadOptions {
    pub fn new(slot: i32, name: impl Into<String>) -> Self {
        Self {
            slot,
            name: name.into(),
            filter_type_name: "Dirac Live".into(),
            description: "Independent filter (avrcal)".into(),
            identity_metadata: true,
            channel_names: true,
            replace_own: false,
            require_mv: Some("00".into()),
            mute: true,
            commit_deadline: Duration::from_secs(60),
        }
    }
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct UploadReport {
    pub slot: i32,
    pub cells_sent: usize,
    pub filter_cells_sent: usize,
    pub channel_names: Option<String>,
    pub commit_progress: Vec<f32>,
    pub committed: bool,
    pub readback_name: Option<String>,
    pub cleanup: Option<String>,
    pub mute_restored: Option<bool>,
    /// (high, low) of the UUID written with the slot, if any: the identity
    /// that [`crate::activation::restore`] requires before deleting.
    pub unique_id: Option<(u64, u64)>,
}

fn denon(e: avrcal_denon::Error) -> UploadError {
    UploadError::Denon(e.to_string())
}

async fn mute_state(d: &Denon) -> Result<bool, UploadError> {
    match d.query_line("MU?", "MU").await.map_err(denon)?.as_str() {
        "MUON" => Ok(true),
        "MUOFF" => Ok(false),
        other => Err(UploadError::Denon(format!("unexpected mute state {other:?}"))),
    }
}

/// Upload `design` into an inactive slot. See the module docs for the
/// transaction; nothing is activated.
pub async fn upload(
    dirac: &DiracClient,
    denon_ctl: Option<&Denon>,
    design: &SlotDesign,
    opts: &UploadOptions,
) -> Result<UploadReport, UploadError> {
    design.check_shape()?;
    let mut c = dirac.clone();
    let mut report = UploadReport { slot: opts.slot, ..UploadReport::default() };

    // 1. Preconditions.
    let active = c.get_active_slot(Void {}).await?.i;
    if active != -1 {
        return Err(UploadError::Refused(format!("slot {active} is active; uploads are only made with no active slot")));
    }
    let mode = c.get_operation_mode(Void {}).await?;
    if mode.filtering_enabled || mode.measure_enabled {
        return Err(UploadError::Refused("filtering or measurement mode is on".into()));
    }
    let engine = c.get_log_sweep_info(avrcal_dirac::proto::Variant { v: 0 }).await?.samplerate;
    if engine != crate::activation::ENGINE_RATE {
        return Err(UploadError::Refused(format!(
            "sweep/export engine at {engine} Hz; a failed export can leave it at 32 kHz and only a HEOS reboot recovered it"
        )));
    }
    let slot = c.get_slot_info(Index { i: opts.slot }).await?;
    let device = c.get_device_info(Void {}).await?;
    if (slot.num_inputs as usize, slot.num_outputs as usize, slot.num_sections) != (design.inputs, design.outputs, 1) {
        return Err(UploadError::Refused(format!(
            "slot reports {}x{} with {} sections; design is {}x{} (preset switching has produced invalid counts)",
            slot.num_inputs, slot.num_outputs, slot.num_sections, design.inputs, design.outputs
        )));
    }
    if device.num_speakers as usize != design.inputs {
        return Err(UploadError::Refused(format!("{} speakers configured, design has {} inputs", device.num_speakers, design.inputs)));
    }
    let was_empty = slot.name.is_empty() && slot.creation_time == 0;
    if !was_empty && !(opts.replace_own && slot.name == opts.name) {
        return Err(UploadError::Refused(format!("slot {} holds {:?}; not overwriting", opts.slot, slot.name)));
    }
    let old_mute = match denon_ctl {
        Some(d) => {
            if let Some(mv) = &opts.require_mv {
                let actual = d.master_volume().await.map_err(denon)?;
                if &actual != mv {
                    return Err(UploadError::Refused(format!("physical volume is MV{actual}, required MV{mv}")));
                }
            }
            Some(mute_state(d).await?)
        }
        None if opts.mute || opts.require_mv.is_some() => {
            return Err(UploadError::Refused("mute / volume checks need Denon telnet control".into()));
        }
        None => None,
    };
    // Validate every cell against the receiver's limits before writing.
    let mut infos: BTreeMap<i32, MrfirInfo> = BTreeMap::new();
    for variant in 0..6 {
        let fi = c.get_filter_info(FilterInfoQuery { r#type: FilterType::MultiRateFilter as i32, variant }).await?;
        match fi.info {
            Some(filter_info::Info::Mrfir(m)) => {
                infos.insert(variant, m);
            }
            _ => return Err(UploadError::Refused(format!("receiver reports no multirate info for variant {variant}"))),
        }
    }
    let mut cells = Vec::new();
    for i in 0..design.inputs as i32 {
        for o in 0..design.outputs as i32 {
            let kind = CellKind::of(i, o);
            let mut per_rate = Vec::new();
            for rate in RATES {
                let variant = kind.variant(rate).expect("known rate");
                per_rate.push(design.cell(i, o, rate).to_cell(i, o, rate, &infos[&variant])?);
            }
            cells.push((i, o, per_rate));
        }
    }
    let resample = c.get_filter_info(FilterInfoQuery { r#type: FilterType::ResampleFilter as i32, variant: 0 }).await?;
    let Some(filter_info::Info::Resample(rs)) = resample.info else {
        return Err(UploadError::Refused("receiver reports no resampler info".into()));
    };
    let fir_taps = |st: &avrcal_dirac::proto::ResampleStageInfo| match st.max_coeffs {
        Some(avrcal_dirac::proto::resample_stage_info::MaxCoeffs::NumFirTaps(n)) => n as usize,
        _ => 0,
    };
    if rs.stages.len() != 1 || rs.stages[0].factor != 4 || fir_taps(&rs.stages[0]) != RESAMPLER_39.len() {
        return Err(UploadError::Refused(format!("resampler info {rs:?} does not match the 39-tap factor-4 table")));
    }
    let speakers = if opts.channel_names {
        let mut v = Vec::new();
        for i in 0..design.inputs as i32 {
            v.push(c.get_speaker_info(Index { i }).await?.name);
        }
        Some(v)
    } else {
        None
    };

    // 2-8. Transfer.
    if let (Some(d), true) = (denon_ctl, opts.mute) {
        d.command("MUON").await.map_err(denon)?;
        tokio::time::sleep(Duration::from_millis(200)).await;
        if !mute_state(d).await? {
            return Err(UploadError::Refused("receiver did not mute".into()));
        }
    }
    let result = transfer(&mut c, opts, &slot, &cells, &rs, speakers, design, &mut report).await;
    if result.is_err() && report.committed {
        report.cleanup = Some("commit reported; slot left in place for inspection".into());
    } else if result.is_err() && was_empty {
        // Delete only a slot that is empty or carries our name.
        let current = c.get_slot_info(Index { i: opts.slot }).await;
        report.cleanup = Some(match current {
            Ok(s) if s.name.is_empty() || s.name == opts.name => match c.delete_slot(Index { i: opts.slot }).await {
                Ok(_) => "deleted partial slot".into(),
                Err(e) => format!("delete failed: {e}"),
            },
            Ok(s) => format!("slot now holds {:?}; not deleted", s.name),
            Err(e) => format!("could not read slot: {e}"),
        });
    }
    if let (Some(d), Some(was_muted), true) = (denon_ctl, old_mute, opts.mute) {
        let restored = d.command(if was_muted { "MUON" } else { "MUOFF" }).await.is_ok()
            && mute_state(d).await.ok() == Some(was_muted);
        report.mute_restored = Some(restored);
    }
    result.map(|()| report)
}

#[allow(clippy::too_many_arguments)]
async fn transfer(
    c: &mut DiracClient,
    opts: &UploadOptions,
    slot: &SlotInfo,
    cells: &[(i32, i32, Vec<avrcal_dirac::proto::FilterCell>)],
    rs: &avrcal_dirac::proto::ResampleInfo,
    speakers: Option<Vec<String>>,
    design: &SlotDesign,
    report: &mut UploadReport,
) -> Result<(), UploadError> {
    let mut info = slot.clone();
    info.slot_index = opts.slot;
    info.name = opts.name.clone();
    info.filter_type_name = opts.filter_type_name.clone();
    info.description = opts.description.clone();
    if opts.identity_metadata {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap();
        let seed = now.as_nanos() as u64 ^ (std::process::id() as u64).rotate_left(32);
        // Not cryptographic: an identifier, not a secret.
        let mix = |x: u64| {
            let mut z = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        };
        info.unique_id = Some(Uuid { high: mix(seed), low: mix(seed ^ 0xA5A5) });
        report.unique_id = Some((mix(seed), mix(seed ^ 0xA5A5)));
        info.creation_time = now.as_secs() as i64;
    }
    c.begin_filter_transfer(info).await?;
    if let Some(names) = speakers {
        match c.set_filter_channel_names(ChannelNames { inputs: names.clone(), outputs: names }).await {
            Ok(_) => report.channel_names = Some("sent".into()),
            Err(e) if e.code() == Code::Unimplemented => report.channel_names = Some("unimplemented".into()),
            Err(e) => return Err(e.into()),
        }
    }
    for (i, o, per_rate) in cells {
        c.set_transfer_cell(CellIndex { input_idx: *i, output_idx: *o, section_idx: 0 }).await?;
        report.cells_sent += 1;
        for cell in per_rate {
            c.set_filter_cell(cell.clone()).await?;
            report.filter_cells_sent += 1;
        }
    }
    c.set_filter_common(FilterCommon {
        common: Some(filter_common::Common::Resample(ResampleCoeffsCommon {
            variant: 0,
            r#type: rs.r#type,
            stages: vec![ResampleStage {
                factor: 4,
                coeffs: Some(resample_stage::Coeffs::Fir(Fir {
                    info: None,
                    fir_taps: RESAMPLER_39.iter().map(|&v| v as f32).collect(),
                })),
            }],
        })),
    })
    .await?;
    for (idx, gd) in design.input_gain_delay.iter().enumerate() {
        c.set_input_gain_delay(GainDelay { input_idx: idx as i32, gain_db: gd.gain_db, delay_ms: gd.delay_ms }).await?;
    }
    // Commit.
    let mut streaming = c.clone().with_stream_deadline(Some(opts.commit_deadline));
    let mut stream = streaming.end_filter_transfer(Index { i: opts.slot }).await?;
    let deadline = tokio::time::Instant::now() + opts.commit_deadline;
    loop {
        let next = tokio::select! {
            n = stream.next() => n,
            _ = tokio::time::sleep_until(deadline) => {
                return Err(UploadError::Failed(format!("commit did not finish within {:?}", opts.commit_deadline)));
            }
        };
        match next {
            None => break,
            Some(Ok(p)) => report.commit_progress.push(p.progress),
            Some(Err(s)) => return Err(DiracError::from_status("EndFilterTransfer", s).into()),
        }
    }
    if report.commit_progress.last().is_none_or(|p| *p < 0.999) {
        return Err(UploadError::Failed(format!("commit ended at {:?} without reaching 100%", report.commit_progress.last())));
    }
    report.committed = true;
    let back = c.get_slot_info(Index { i: opts.slot }).await?;
    report.readback_name = Some(back.name.clone());
    if back.name != opts.name {
        return Err(UploadError::Failed(format!("slot reads back {:?}, expected {:?}", back.name, opts.name)));
    }
    Ok(())
}

/// Delete `slot` only if it holds exactly `name` (never someone else's slot).
pub async fn delete_own_slot(dirac: &DiracClient, slot: i32, name: &str) -> Result<(), UploadError> {
    let mut c = dirac.clone();
    let current = c.get_slot_info(Index { i: slot }).await?;
    if current.name != name {
        return Err(UploadError::Refused(format!("slot {slot} holds {:?}, not {name:?}", current.name)));
    }
    c.delete_slot(Index { i: slot }).await?;
    let after = c.get_slot_info(Index { i: slot }).await?;
    if !after.name.is_empty() {
        return Err(UploadError::Failed(format!("slot {slot} still holds {:?} after delete", after.name)));
    }
    Ok(())
}
