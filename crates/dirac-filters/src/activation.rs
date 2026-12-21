//! Activating an uploaded slot and restoring the receiver afterwards, in the
//! order verified on the X3800H (tests 22:45:28 and 22:47:16 UTC 2026-12-18).
//!
//! Verified: native import (`OPDLSSL<n>IMP ON`) and native selection
//! (`PSDIRAC <n>`) with the RPC selection, requested filtering and a 48 kHz
//! sweep engine, on two consecutive polls.
//!
//! Acoustically verified (2026-12-18): with the slot activated this way, half-gain versus unity
//! coefficients measured -5.5/-6.1 dB at 997 Hz and -4.9/-6.6 dB at 3001 Hz
//! (expected -6.02 dB) through the UMIK, left channel. Not covered by that
//! test: cross-channel coefficients and full-band response.
//!
//! Do not run a measurement session concurrently: both use the single
//! `Notifications` client slot ("client already connected").

use crate::upload::UploadError;
use avrcal_denon::Denon;
use avrcal_dirac::proto::{ClientChangeType, ClientNotificationInfo, Index, OperationMode, SlotInfo, Uuid, Variant, Void};
use avrcal_dirac::rest::DiracRest;
use avrcal_dirac::{Code, DiracClient, DiracError};
use serde::Serialize;
use std::collections::BTreeMap;
use std::time::{Duration, Instant};
use tokio_stream::StreamExt;

/// Rate the sweep/export engine must be at. After a failed export it can be
/// left at 32 kHz; only a HEOS module reboot restored it (and the reboot
/// changes the gRPC port).
pub const ENGINE_RATE: f32 = 48000.0;

/// Native (telnet) settings snapshotted before a write and restored after:
/// (query, reply prefix).
pub const NATIVE_SETTINGS: [(&str, &str); 6] = [
    ("SPPR ?", "SPPR "),
    ("SI?", "SI"),
    ("MS?", "MS"),
    ("PSMULTEQ: ?", "PSMULTEQ:"),
    ("PSDYNEQ ?", "PSDYNEQ "),
    ("PSDYNVOL ?", "PSDYNVOL "),
];
/// Settings that follow the input signal (a Dolby surround mode cannot be
/// selected without a Dolby source): restored when possible, else a warning.
pub const SOURCE_DEPENDENT: [&str; 1] = ["MS?"];
/// Audyssey controls: never written while Dirac is natively selected.
pub const AUDYSSEY_CONTROLS: [&str; 3] = ["PSMULTEQ: ?", "PSDYNEQ ?", "PSDYNVOL ?"];
/// Speaker level, distance and crossover queries (must be unchanged after).
pub const SPEAKER_SETTINGS: [&str; 3] = ["SSLEV", "SSSDE", "SSCFR"];

fn denon(e: avrcal_denon::Error) -> UploadError {
    UploadError::Denon(e.to_string())
}

/// See [`Denon::query_line`].
pub async fn query_line(d: &Denon, q: &str, prefix: &str) -> Result<String, avrcal_denon::Error> {
    d.query_line(q, prefix).await
}

fn prefix_of(q: &str) -> &'static str {
    NATIVE_SETTINGS.iter().find(|(query, _)| *query == q).map(|(_, p)| *p).unwrap_or("")
}

/// Receiver state to return to.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Snapshot {
    pub mode: (bool, bool, bool, bool, bool),
    pub muted: bool,
    pub mv: String,
    /// query -> exact reply line.
    pub native: BTreeMap<String, String>,
    /// prefix -> (key -> value).
    pub speakers: BTreeMap<String, BTreeMap<String, String>>,
}

fn mode_tuple(m: &OperationMode) -> (bool, bool, bool, bool, bool) {
    (m.gain_enabled, m.delay_enabled, m.filtering_enabled, m.measure_enabled, m.streaming_enabled)
}

fn mode_from(t: (bool, bool, bool, bool, bool)) -> OperationMode {
    OperationMode { gain_enabled: t.0, delay_enabled: t.1, filtering_enabled: t.2, measure_enabled: t.3, streaming_enabled: t.4 }
}

async fn speaker_settings(d: &Denon) -> Result<BTreeMap<String, BTreeMap<String, String>>, UploadError> {
    let mut out = BTreeMap::new();
    for prefix in SPEAKER_SETTINGS {
        // Multi-line reply terminated by "<prefix> END"; retry until the
        // terminator arrives (replies can be partial or unsolicited-only).
        let end = format!("{prefix} END");
        let mut complete = None;
        for attempt in 0..6 {
            if attempt > 0 {
                tokio::time::sleep(Duration::from_millis(150)).await;
            }
            let lines = d.command(&format!("{prefix} ?")).await.map_err(denon)?;
            if lines.iter().any(|l| *l == end) {
                complete = Some(lines);
                break;
            }
        }
        let lines = complete.ok_or_else(|| UploadError::Denon(format!("no complete {prefix} reply (missing {end})")))?;
        let mut values = BTreeMap::new();
        for line in lines {
            if line.starts_with(prefix) && line != end {
                if let Some((k, v)) = line.split_once(' ') {
                    values.insert(k.to_string(), v.to_string());
                }
            }
        }
        if values.is_empty() {
            return Err(UploadError::Denon(format!("no speaker settings for {prefix}")));
        }
        out.insert(prefix.to_string(), values);
    }
    Ok(out)
}

/// Snapshot everything [`restore`] returns to.
pub async fn snapshot(dirac: &DiracClient, d: &Denon) -> Result<Snapshot, UploadError> {
    let mode = dirac.clone().get_operation_mode(Void {}).await?;
    let muted = query_line(d, "MU?", "MU").await.map_err(denon)? == "MUON";
    let mut native = BTreeMap::new();
    for (q, prefix) in NATIVE_SETTINGS {
        native.insert(q.to_string(), query_line(d, q, prefix).await.map_err(denon)?);
    }
    Ok(Snapshot {
        mode: mode_tuple(&mode),
        muted,
        mv: d.master_volume().await.map_err(denon)?,
        native,
        speakers: speaker_settings(d).await?,
    })
}

/// Sweep/export engine rate from `GetLogSweepInfo(0)`.
pub async fn engine_rate(dirac: &DiracClient) -> Result<f32, UploadError> {
    Ok(dirac.clone().get_log_sweep_info(Variant { v: 0 }).await?.samplerate)
}

/// Send `MEASUREMENT_MODE_EXITED` on a short-lived `Notifications` stream.
/// A deadline expiry is normal (the receiver keeps the stream open);
/// RESOURCE_EXHAUSTED means another client holds the stream.
pub async fn exit_measurement_session(dirac: &DiracClient) -> Result<String, UploadError> {
    let mut c = dirac.clone().with_stream_deadline(Some(Duration::from_secs(3)));
    let msg = ClientNotificationInfo { changes: vec![ClientChangeType::MeasurementModeExited as i32] };
    let call = async {
        let mut stream = c.notifications(tokio_stream::iter(vec![msg])).await?;
        while let Some(item) = stream.next().await {
            item.map_err(|s| DiracError::from_status("Notifications", s))?;
        }
        Ok::<_, DiracError>(())
    };
    match tokio::time::timeout(Duration::from_secs(4), call).await {
        Err(_) => Ok("deadline (normal)".into()),
        Ok(Ok(())) => Ok("ok".into()),
        Ok(Err(e)) if e.code() == Code::DeadlineExceeded => Ok("deadline (normal)".into()),
        Ok(Err(e)) if e.code() == Code::ResourceExhausted => Err(UploadError::Refused(format!(
            "another client holds the Notifications stream ({}); is a measurement running?",
            e.message()
        ))),
        Ok(Err(e)) => Err(e.into()),
    }
}

#[derive(Debug, Clone)]
pub struct ActivationOptions {
    /// Physical `MV` required before activating ("00" in the verified tests).
    pub require_mv: Option<String>,
    /// Require the receiver muted (the verified tests were muted).
    pub require_muted: bool,
    pub poll_interval: Duration,
    pub max_polls: usize,
    /// Consecutive matching polls required.
    pub matching_polls: usize,
}

impl Default for ActivationOptions {
    fn default() -> Self {
        Self {
            require_mv: Some("00".into()),
            require_muted: true,
            poll_interval: Duration::from_secs(2),
            max_polls: 45,
            matching_polls: 2,
        }
    }
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct Poll {
    pub native_import: String,
    pub native_selection: String,
    pub active_index: i32,
    pub filtering: bool,
    pub engine_rate: f32,
    pub matched: bool,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct ActivationReport {
    pub exit_notification: String,
    pub polls: Vec<Poll>,
    pub confirmed: bool,
}

/// Activate `slot` (0-based; native names it `slot + 1`) in the verified
/// order: exit the measurement session, request filtering, select the slot,
/// request filtering again, then wait for native import + selection, RPC
/// selection, filtering and a 48 kHz engine on consecutive polls.
pub async fn activate(dirac: &DiracClient, d: &Denon, slot: i32, opts: &ActivationOptions) -> Result<ActivationReport, UploadError> {
    let mut c = dirac.clone();
    if let Some(mv) = &opts.require_mv {
        let actual = d.master_volume().await.map_err(denon)?;
        if &actual != mv {
            return Err(UploadError::Refused(format!("physical volume is MV{actual}, required MV{mv}")));
        }
    }
    if opts.require_muted && d.query_line("MU?", "MU").await.map_err(denon)? != "MUON" {
        return Err(UploadError::Refused("receiver is not muted".into()));
    }
    let rate = engine_rate(dirac).await?;
    if rate != ENGINE_RATE {
        return Err(UploadError::Refused(format!("sweep/export engine at {rate} Hz; needs recovery to 48000 Hz first")));
    }
    let mut report = ActivationReport { exit_notification: exit_measurement_session(dirac).await?, ..Default::default() };
    let filtering_on = OperationMode { filtering_enabled: true, ..OperationMode::default() };
    // Persist the requested state first: restoreState reads it during the
    // export's rate changes (backend stays off while no slot is active).
    c.set_operation_mode(filtering_on.clone()).await?;
    if !c.get_operation_mode(Void {}).await?.filtering_enabled {
        return Err(UploadError::Failed("requested filtering state did not persist".into()));
    }
    match c.clone().with_timeout(Duration::from_secs(30)).set_active_slot(Index { i: slot }).await {
        Ok(_) => {}
        Err(e) if e.code() == Code::DeadlineExceeded => {} // selection starts an asynchronous export
        Err(e) => return Err(e.into()),
    }
    c.set_operation_mode(filtering_on).await?;
    let (import, selection) = (format!("OPDLSSL{}IMP ON", slot + 1), format!("PSDIRAC {}", slot + 1));
    let mut matching = 0;
    for _ in 0..opts.max_polls {
        tokio::time::sleep(opts.poll_interval).await;
        let native_import = d.query_line("OPDLS ?", &format!("OPDLSSL{}IMP", slot + 1)).await.map_err(denon)?;
        let native_selection = d.query_line("PSDIRAC ?", "PSDIRAC").await.map_err(denon)?;
        let mode = c.get_operation_mode(Void {}).await?;
        let active_index = c.get_active_slot(Void {}).await?.i;
        let engine = engine_rate(dirac).await?;
        let matched = native_import == import
            && native_selection.split_whitespace().collect::<Vec<_>>().join(" ") == selection
            && active_index == slot
            && mode.filtering_enabled
            && engine == ENGINE_RATE;
        report.polls.push(Poll { native_import, native_selection, active_index, filtering: mode.filtering_enabled, engine_rate: engine, matched });
        if matched {
            matching += 1;
            if matching >= opts.matching_polls {
                report.confirmed = true;
                return Ok(report);
            }
        } else {
            matching = 0;
        }
    }
    Ok(report)
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct RestoreReport {
    /// Every step's outcome; restoration is verified only if `verified`.
    pub steps: Vec<(String, String)>,
    pub errors: Vec<String>,
    /// Differences that cannot be restored on command and do not invalidate
    /// the restoration (source-dependent settings such as the surround mode).
    pub warnings: Vec<String>,
    pub stable_seconds: f64,
    pub verified: bool,
}

#[derive(Debug, Clone)]
pub struct RestoreOptions {
    pub stable_for: Duration,
    pub give_up_after: Duration,
    pub poll_interval: Duration,
}

impl Default for RestoreOptions {
    fn default() -> Self {
        Self { stable_for: Duration::from_secs(10), give_up_after: Duration::from_secs(60), poll_interval: Duration::from_secs(1) }
    }
}

/// Undo an activation/upload. Every step is attempted even if an earlier one
/// fails: minimum volume, mute, operation mode, REST clear of the selection
/// (only once filtering reads off), delete the slot only if name AND UUID
/// match (`owned`), measurement-session exit, native settings, then require
/// matching readbacks for `stable_for` (selection -1, slot empty, mode as
/// saved, MV00, 48 kHz engine, native Dirac off, import off, native settings,
/// speaker settings) before restoring mute.
pub async fn restore(
    dirac: &DiracClient,
    d: &Denon,
    rest: &DiracRest,
    slot: i32,
    owned: Option<(&str, Uuid)>,
    saved: &Snapshot,
    opts: &RestoreOptions,
) -> RestoreReport {
    let mut r = RestoreReport::default();
    let mut c = dirac.clone();
    macro_rules! step {
        ($name:expr, $e:expr) => {{
            match $e {
                Ok(v) => r.steps.push(($name.to_string(), format!("{v:?}"))),
                Err(e) => {
                    r.steps.push(($name.to_string(), format!("error: {e}")));
                    r.errors.push(format!("{}: {e}", $name));
                }
            }
        }};
    }
    step!("minimum_volume", d.set_master_volume_verified("00").await);
    step!("mute", d.command("MUON").await);
    step!("restore_mode", c.set_operation_mode(mode_from(saved.mode)).await);
    tokio::time::sleep(Duration::from_secs(2)).await;
    let clear = async {
        if c.get_operation_mode(Void {}).await.map_err(|e| e.to_string())?.filtering_enabled && !saved.mode.2 {
            return Err("filtering still on; not clearing the selection".to_string());
        }
        rest.clear_active_slot().await.map_err(|e| e.to_string())
    };
    step!("clear_active_slot_rest", clear.await);
    let delete = async {
        let current: SlotInfo = c.get_slot_info(Index { i: slot }).await.map_err(|e| e.to_string())?;
        if current.name.is_empty() && current.creation_time == 0 {
            return Ok("already empty".to_string());
        }
        match owned {
            Some((name, uuid)) if current.name == name && current.unique_id == Some(uuid) => {
                c.delete_slot(Index { i: slot }).await.map_err(|e| e.to_string())?;
                Ok("deleted".to_string())
            }
            _ => Err(format!("slot {slot} holds {:?} (identity does not match); not deleting", current.name)),
        }
    };
    step!("delete_owned_slot", delete.await);
    step!("exit_measurement_session", exit_measurement_session(dirac).await);
    for (q, line) in &saved.native {
        let restore_one = async {
            let now = query_line(d, q, prefix_of(q)).await.map_err(|e| e.to_string())?;
            if &now != line {
                // Writing Audyssey controls while Dirac is natively selected
                // makes the receiver show "Run Audyssey Auto Setup". Report instead.
                if AUDYSSEY_CONTROLS.contains(&q.as_str()) {
                    let dirac = d.query_line("PSDIRAC ?", "PSDIRAC").await.map_err(|e| e.to_string())?;
                    if dirac != "PSDIRAC OFF" {
                        return Err(format!("{q} differs ({now:?}) but Dirac is still selected ({dirac}); not writing Audyssey controls"));
                    }
                }
                d.command(line).await.map_err(|e| e.to_string())?;
                tokio::time::sleep(Duration::from_millis(500)).await;
                let after = query_line(d, q, prefix_of(q)).await.map_err(|e| e.to_string())?;
                if &after != line {
                    return Err(format!("{q} did not restore to {line} (reads {after})"));
                }
            }
            Ok(())
        };
        if SOURCE_DEPENDENT.contains(&q.as_str()) {
            match restore_one.await {
                Ok(()) => r.steps.push((format!("restore {q}"), "Ok(())".into())),
                Err(e) => {
                    r.steps.push((format!("restore {q}"), format!("warning: {e}")));
                    r.warnings.push(format!("{q}: {e}; it follows the input signal"));
                }
            }
        } else {
            step!(format!("restore {q}"), restore_one.await);
        }
    }
    step!(
        "speaker_settings",
        match speaker_settings(d).await {
            Ok(s) if s == saved.speakers => Ok(()),
            Ok(_) => Err("speaker levels, distances or crossovers differ from the snapshot".to_string()),
            Err(e) => Err(e.to_string()),
        }
    );

    let import_off = format!("OPDLSSL{}IMP OFF", slot + 1);
    let until = Instant::now() + opts.give_up_after;
    let mut stable_since: Option<Instant> = None;
    let mut reclears = 0;
    while Instant::now() < until {
        // A persisted filtering request can re-apply the stale index after it
        // was cleared (observed 2026-12-19); clear again, a bounded number of times.
        if !saved.mode.2 && reclears < 5 {
            let stale = match (c.get_active_slot(Void {}).await, c.get_operation_mode(Void {}).await) {
                (Ok(a), Ok(m)) => a.i != -1 || m.filtering_enabled,
                _ => false,
            };
            if stale {
                reclears += 1;
                stable_since = None;
                let again = async {
                    c.set_operation_mode(mode_from(saved.mode)).await.map_err(|e| e.to_string())?;
                    tokio::time::sleep(opts.poll_interval * 2).await;
                    rest.clear_active_slot().await.map_err(|e| e.to_string())
                };
                let outcome = again.await;
                r.steps.push(("reclear_selection".into(), format!("{outcome:?}")));
                continue;
            }
        }
        let check = async {
            let active = c.get_active_slot(Void {}).await.ok()?.i;
            let s = c.get_slot_info(Index { i: slot }).await.ok()?;
            let mode = c.get_operation_mode(Void {}).await.ok()?;
            let engine = engine_rate(dirac).await.ok()?;
            let mv = d.master_volume().await.ok()?;
            let dirac_native = query_line(d, "PSDIRAC ?", "PSDIRAC").await.ok()?;
            let opdls = d.query_line("OPDLS ?", &format!("OPDLSSL{}IMP", slot + 1)).await.ok()?;
            let mut natives_ok = true;
            for (q, line) in &saved.native {
                if !SOURCE_DEPENDENT.contains(&q.as_str()) {
                    natives_ok &= &query_line(d, q, prefix_of(q)).await.ok()? == line;
                }
            }
            Some(
                active == -1
                    && s.name.is_empty()
                    && s.creation_time == 0
                    && mode_tuple(&mode) == saved.mode
                    && mv == "00"
                    && engine == ENGINE_RATE
                    && dirac_native == "PSDIRAC OFF"
                    && opdls == import_off
                    && natives_ok,
            )
        };
        if check.await == Some(true) {
            let since = *stable_since.get_or_insert_with(Instant::now);
            if since.elapsed() >= opts.stable_for {
                r.stable_seconds = since.elapsed().as_secs_f64();
                break;
            }
        } else {
            stable_since = None;
        }
        tokio::time::sleep(opts.poll_interval).await;
    }
    if r.stable_seconds < opts.stable_for.as_secs_f64() {
        r.errors.push(format!("restoration did not stay consistent for {:?}", opts.stable_for));
    }
    if r.errors.is_empty() {
        step!("restore_mute", d.command(if saved.muted { "MUON" } else { "MUOFF" }).await);
        if saved.mv != "00" {
            step!("restore_volume", d.set_master_volume_verified(&saved.mv).await);
        }
    }
    r.verified = r.errors.is_empty();
    r
}
