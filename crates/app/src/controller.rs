//! The one active measurement session: which source, its positions, and the
//! cancel signal. Independent of the window toolkit; the Tauri commands are
//! thin wrappers around it.
//!
//! The source lock is held for the whole of a measurement, so nothing else
//! touches the receiver meanwhile. The cancel sender lives in its own lock,
//! so [`Controller::cancel`] never waits.

use crate::positions::{PositionView, Positions};
use crate::review::{ReviewData, build_review};
use crate::save::{Exports, SaveResult, renumber, save};
use avrcal_capture::CaptureConfig;
use avrcal_measurement::{EqState, MeasurementRole, MeasurementSet};
use avrcal_minidsp::{MiniDspUnitConfig, SavedMiniDspUnit};
use avrcal_sources::audyssey_mic::{AudysseyMic, StartOptions};
use avrcal_sources::avr_control::AvrBrand;
use avrcal_sources::coreelec_sweep::kodi::KodiConfig;
use avrcal_sources::coreelec_sweep::wav::Layout;
use avrcal_sources::coreelec_sweep::{CoreelecMode, CoreelecSweep, CoreelecSweepConfig};
use avrcal_sources::receiver_sweep::{LevelStep, MiniDspLevelAdjustment, ReceiverSweep, ReceiverSweepConfig, check_level};
use avrcal_sources::{Event, Source};
use serde::{Deserialize, Serialize};
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use tokio::sync::watch;

/// What the USB-mic walkthrough collected.
#[derive(Debug, Clone, Deserialize)]
pub struct UsbStart {
    pub host: String,
    pub device: String,
    /// 1-based input channel.
    pub channel: u16,
    pub exclusive: bool,
    pub level_db: f64,
    pub calibration: Option<String>,
}

/// What the CoreELEC setup collected (raw room capture or post-EQ verification).
#[derive(Debug, Clone, Deserialize)]
pub struct CoreelecStart {
    #[serde(default)]
    pub mode: CoreelecMode,
    pub kodi_host: String,
    pub kodi_port: u16,
    pub kodi_user: Option<String>,
    pub kodi_password: Option<String>,
    pub layout: Layout,
    pub sweep_level_dbfs: f64,
    pub lfe_offset_db: f64,
    /// Optional AVR IP for network control & read-only metadata (preset, EQ mode, volume).
    pub receiver_host: Option<String>,
    /// Optional AVR brand family (`denon_marantz`, `arcam`, `yamaha`, `pioneer`,
    /// `onkyo`, `integra`, `anthem`, `nad`, `generic`). Defaults to `denon_marantz`
    /// when `receiver_host` is provided, or `generic` when omitted.
    #[serde(default)]
    pub avr_brand: Option<AvrBrand>,
    pub device: String,
    /// 1-based input channel.
    pub channel: u16,
    pub exclusive: bool,
    pub calibration: Option<String>,
    /// Optional directory containing TrueHD Atmos single-speaker `.mlp`/`.thd` clips.
    #[serde(default)]
    pub atmos_clip_dir: Option<String>,
    /// Optional explicit speaker list for dynamic TrueHD Atmos `.mka` splicing.
    #[serde(default)]
    pub atmos_speakers: Option<Vec<String>>,
    /// Optional 1..N external MiniDSP processors (`minidsp-rs` HTTP API) mapped
    /// into the signal chain for preset-safe per-output measurement.
    #[serde(default)]
    pub minidsp_units: Vec<MiniDspUnitConfig>,
}

/// Everything the page shows about the session, returned after every action.
#[derive(Debug, Clone, Serialize, ts_rs::TS)]
pub struct SessionView {
    /// "audyssey", "usb", or "coreelec"; `None` when no session is active.
    pub kind: Option<String>,
    pub receiver: Option<String>,
    /// Channels known before measuring (Audyssey, CoreELEC); empty for USB.
    pub channels: Vec<String>,
    pub positions: Vec<PositionView>,
    pub next_position: Option<u32>,
    pub can_finish: bool,
    pub restore_blocked: bool,
    /// Why the source ended (cancel or error); its positions can still be saved.
    pub ended: Option<String>,
    /// Positions may be measured: always for Audyssey and CoreELEC; after the
    /// level check for the receiver-sweep USB mic.
    pub level_ready: bool,
    /// USB mic: the volume positions are measured at.
    pub level_db: Option<f64>,
    /// USB mic: per-speaker stimulus gains positions are measured with.
    pub stimulus_gains: Vec<(i32, f64)>,
    /// Audyssey mic: 1-based subwoofer indices supporting `START_LVLM` level matching.
    pub sub_channels: Vec<u8>,
    /// Auto-saved session folder ID inside `sessions/` (e.g., `"session-1797800000"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// Per-output MiniDSP level deviations and applied gains from the level check.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub minidsp_levels: Vec<MiniDspLevelAdjustment>,
}

enum Active {
    Audyssey { mic: Box<AudysseyMic>, host: String, port: u16, work_dir: PathBuf },
    Usb { sweep: Box<ReceiverSweep>, work_dir: PathBuf },
    Coreelec { sweep: Box<CoreelecSweep>, work_dir: PathBuf, mode: CoreelecMode },
}

#[derive(Default)]
struct Inner {
    active: Option<Active>,
    receiver: Option<String>,
    channels: Vec<String>,
    positions: Positions,
    ended: Option<String>,
    failed: Vec<PathBuf>,
    /// USB / CoreELEC: (volume, stimulus gains) chosen by the level check.
    level: Option<(f64, Vec<(i32, f64)>)>,
    /// CoreELEC: user chose to keep their current AVR volume untouched.
    level_skipped: bool,
    level_steps: u32,
}

pub struct Controller {
    inner: tokio::sync::Mutex<Inner>,
    cancel: std::sync::Mutex<Option<watch::Sender<bool>>>,
    /// A session exists; readable without waiting for a measurement.
    active: std::sync::atomic::AtomicBool,
    /// A background AVR restore or Audyssey EXIT_AUDMD task is currently in flight.
    bg_pending: std::sync::Arc<std::sync::atomic::AtomicBool>,
    work_root: PathBuf,
    /// Optional Tauri bundle resource directory containing `resources/atmos-clips`.
    resource_dir: Option<PathBuf>,
    /// Non-blocking background AVR restore / Audyssey exit task, awaited before
    /// any new measurement begins or when the application shuts down.
    bg_restore: tokio::sync::Mutex<Option<tokio::task::JoinHandle<()>>>,
}

fn stamp() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn unique_session_dir(work_root: &Path) -> PathBuf {
    let base = format!("session-{}", stamp());
    let first = work_root.join(&base);
    if !first.exists() {
        return first;
    }
    for n in 2..1000 {
        let candidate = work_root.join(format!("{base}-{n}"));
        if !candidate.exists() {
            return candidate;
        }
    }
    first
}

impl Controller {
    /// USB capture folders go to `work_root/session-<unix time>/`.
    pub fn new(work_root: PathBuf) -> Self {
        Self::with_resource_dir(work_root, None)
    }

    pub fn with_resource_dir(work_root: PathBuf, resource_dir: Option<PathBuf>) -> Self {
        Self {
            inner: Default::default(),
            cancel: std::sync::Mutex::new(None),
            active: Default::default(),
            bg_pending: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            work_root,
            resource_dir,
            bg_restore: tokio::sync::Mutex::new(None),
        }
    }

    fn active_work_dir(inner: &Inner) -> Option<&Path> {
        match &inner.active {
            Some(Active::Audyssey { work_dir, .. }) => Some(work_dir.as_path()),
            Some(Active::Usb { work_dir, .. }) => Some(work_dir.as_path()),
            Some(Active::Coreelec { work_dir, .. }) => Some(work_dir.as_path()),
            None => None,
        }
    }

    /// Populate first-class provenance metadata (`created`, `role`, `eq_state`, `label`)
    /// on a `MeasurementSet` produced by the active session.
    fn enrich_set(inner: &Inner, set: &mut MeasurementSet) {
        set.manifest.ensure_created_now();
        set.manifest.infer_metadata_from_extra();

        let (default_role, default_source, default_eq, default_bm) = match &inner.active {
            Some(Active::Audyssey { .. }) => (
                MeasurementRole::Raw,
                "audyssey_mic",
                Some("off".to_string()),
                Some("bypassed".to_string()),
            ),
            Some(Active::Usb { .. }) => (
                MeasurementRole::Raw,
                "dirac_usb",
                Some("off".to_string()),
                Some("bypassed".to_string()),
            ),
            Some(Active::Coreelec { mode: CoreelecMode::Raw, .. }) => (
                MeasurementRole::Raw,
                "coreelec_raw",
                Some("off".to_string()),
                Some("bypassed".to_string()),
            ),
            Some(Active::Coreelec { mode: CoreelecMode::PostEq, .. }) => (
                MeasurementRole::Validation,
                "coreelec_post_eq",
                None,
                Some("active".to_string()),
            ),
            None => return,
        };

        if set.manifest.role == MeasurementRole::Unknown {
            set.manifest.role = default_role;
        }
        if let Some(eq) = set.manifest.eq_state.as_mut() {
            if eq.source.is_none() {
                eq.source = Some(default_source.to_string());
            }
            if eq.active_eq.is_none() {
                eq.active_eq = default_eq;
            }
            if eq.bass_management.is_none() {
                eq.bass_management = default_bm;
            }
        } else {
            set.manifest.eq_state = Some(EqState {
                active_eq: default_eq,
                slot_or_preset: None,
                bass_management: default_bm,
                source: Some(default_source.to_string()),
            });
        }
        if set.manifest.label.as_deref().map(str::trim).unwrap_or("").is_empty() {
            let role_tag = match set.manifest.role {
                MeasurementRole::Raw => "raw",
                MeasurementRole::Validation => "validation",
                MeasurementRole::Reference => "reference",
                MeasurementRole::Custom => "custom",
                MeasurementRole::Unknown => "capture",
            };
            let base = set
                .manifest
                .receiver
                .model
                .as_deref()
                .or(inner.receiver.as_deref())
                .unwrap_or("Capture");
            set.manifest.label = Some(format!("{base} ({role_tag})"));
        }
    }

    /// Persist a self-contained, immediately recoverable `MeasurementSet`
    /// (`manifest.json` + `ir/P*.wav`) directly inside `work_dir` after every
    /// capture or position removal — no manual export needed.
    fn auto_persist_locked(inner: &Inner) {
        let Some(work_dir) = Self::active_work_dir(inner) else {
            return;
        };
        let raw_set = match &inner.active {
            Some(Active::Audyssey { mic, .. }) => mic.measurement_set(),
            Some(Active::Usb { sweep, .. }) => sweep.measurement_set(),
            Some(Active::Coreelec { sweep, .. }) => sweep.measurement_set(),
            None => return,
        };
        let Ok(mut set) = raw_set else {
            return;
        };
        let map = inner.positions.renumbering();
        if map.is_empty() {
            return;
        }
        renumber(&mut set, &map);
        if set.responses.is_empty() {
            return;
        }
        Self::enrich_set(inner, &mut set);
        let _ = std::fs::create_dir_all(work_dir);
        let _ = set.write(work_dir);
    }

    async fn await_bg_restore(&self) {
        let handle = self.bg_restore.lock().await.take();
        if let Some(h) = handle {
            let _ = h.await;
        }
        self.bg_pending.store(false, std::sync::atomic::Ordering::SeqCst);
    }

    async fn spawn_bg_task<F>(&self, fut: F)
    where
        F: std::future::Future<Output = ()> + Send + 'static,
    {
        let mut guard = self.bg_restore.lock().await;
        let prev = guard.take();
        let flag = self.bg_pending.clone();
        flag.store(true, std::sync::atomic::Ordering::SeqCst);
        *guard = Some(tokio::spawn(async move {
            if let Some(h) = prev {
                let _ = h.await;
            }
            fut.await;
            flag.store(false, std::sync::atomic::Ordering::SeqCst);
        }));
    }

    async fn spawn_bg_restore(&self, pending: Option<(std::net::IpAddr, avrcal_sources::avr_raw::RawAvrSaved)>) {
        let Some((ip, saved)) = pending else {
            return;
        };
        self.spawn_bg_task(async move {
            let denon = avrcal_denon::Denon::new(ip.to_string());
            let _ = avrcal_sources::avr_raw::restore(&denon, &saved).await;
        })
        .await;
    }

    async fn spawn_bg_minidsp_restore(&self, pending: Vec<SavedMiniDspUnit>) {
        if pending.is_empty() {
            return;
        }
        self.spawn_bg_task(async move {
            let _ = avrcal_minidsp::restore_units(&pending).await;
        })
        .await;
    }

    async fn spawn_bg_audyssey_exit(&self, session: Option<avrcal_sources::audyssey_mic::Session>) {
        let Some(session) = session else {
            return;
        };
        self.spawn_bg_task(async move {
            let _ = session.finish().await;
        })
        .await;
    }

    fn view_of(inner: &Inner) -> SessionView {
        let kind = inner.active.as_ref().map(|a| match a {
            Active::Audyssey { .. } => "audyssey".to_string(),
            Active::Usb { .. } => "usb".to_string(),
            Active::Coreelec { .. } => "coreelec".to_string(),
        });
        let source_open = match &inner.active {
            Some(Active::Audyssey { mic, .. }) => mic.session().is_some(),
            Some(_) => true,
            None => false,
        };
        let live = source_open && inner.ended.is_none();
        let sub_channels = match &inner.active {
            Some(Active::Audyssey { mic, .. }) => mic.sub_level_subs(),
            _ => Vec::new(),
        };
        let needs_level = match &inner.active {
            Some(Active::Audyssey { .. }) => !sub_channels.is_empty(),
            Some(Active::Usb { .. }) => true,
            Some(Active::Coreelec { sweep, .. }) => sweep.has_receiver(),
            _ => false,
        };
        let session_id = Self::active_work_dir(inner)
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .map(str::to_string);
        let minidsp_levels = match &inner.active {
            Some(Active::Coreelec { sweep, .. }) => sweep.minidsp_levels().to_vec(),
            _ => Vec::new(),
        };
        SessionView {
            kind,
            receiver: inner.receiver.clone(),
            channels: inner.channels.clone(),
            positions: inner.positions.views(),
            next_position: if live { inner.positions.next_position() } else { None },
            can_finish: inner.positions.can_finish(),
            restore_blocked: inner.positions.restore_blocked(),
            ended: inner.ended.clone(),
            level_ready: !needs_level || inner.level.is_some() || inner.level_skipped,
            level_db: inner.level.as_ref().map(|l| l.0),
            stimulus_gains: inner.level.as_ref().map(|l| l.1.clone()).unwrap_or_default(),
            sub_channels,
            session_id,
            minidsp_levels,
        }
    }

    /// Whether a session exists or a background AVR restore is in flight,
    /// answered at once even while a measurement runs (for the window-close handler).
    pub fn is_active(&self) -> bool {
        self.active.load(std::sync::atomic::Ordering::SeqCst)
            || self.bg_pending.load(std::sync::atomic::Ordering::SeqCst)
    }

    pub async fn view(&self) -> SessionView {
        Self::view_of(&*self.inner.lock().await)
    }

    async fn start_audyssey_locked(
        work_root: &Path,
        inner: &mut Inner,
        host: &str,
        port: u16,
    ) -> Result<(), String> {
        let mic = AudysseyMic::start(host, port, &StartOptions::default()).await.map_err(|e| e.to_string())?;
        let work_dir = unique_session_dir(work_root);
        std::fs::create_dir_all(&work_dir).map_err(|e| format!("{}: {e}", work_dir.display()))?;
        inner.receiver = mic
            .session()
            .and_then(|s| s.status.get("Model").and_then(|m| m.as_str()).map(str::to_string))
            .or_else(|| Some(host.to_string()));
        inner.channels = mic.channels().to_vec();
        inner.active = Some(Active::Audyssey { mic: Box::new(mic), host: host.to_string(), port, work_dir });
        Ok(())
    }

    /// Enter Audyssey measurement mode (readiness is checked by the source).
    pub async fn start_audyssey(&self, host: &str, port: u16) -> Result<SessionView, String> {
        self.await_bg_restore().await;
        let mut inner = self.inner.lock().await;
        if inner.active.is_some() {
            return Err("a session is already active".into());
        }
        // Active before the receiver is touched: a window close during the
        // start (ENTER_AUDY in flight) must wait and then end the session.
        self.active.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Err(e) = Self::start_audyssey_locked(&self.work_root, &mut inner, host, port).await {
            self.active.store(false, std::sync::atomic::Ordering::SeqCst);
            return Err(e);
        }
        Ok(Self::view_of(&inner))
    }

    /// Prepare a USB-mic session; nothing on the receiver changes until the
    /// first position is measured.
    pub async fn start_usb(&self, cfg: UsbStart) -> Result<SessionView, String> {
        self.await_bg_restore().await;
        let mut inner = self.inner.lock().await;
        if inner.active.is_some() {
            return Err("a session is already active".into());
        }
        check_level(cfg.level_db)?;
        let host: IpAddr = cfg.host.parse().map_err(|_| format!("{:?} is not an IP address", cfg.host))?;
        let work_dir = unique_session_dir(&self.work_root);
        std::fs::create_dir_all(&work_dir).map_err(|e| format!("{}: {e}", work_dir.display()))?;
        let sweep = ReceiverSweep::new(ReceiverSweepConfig {
            host,
            level_db: cfg.level_db,
            capture: CaptureConfig { device: cfg.device, rate: 48000, channel: cfg.channel, exclusive: cfg.exclusive },
            calibration: cfg.calibration.map(PathBuf::from),
            cal_taps: 8192,
            work_dir: work_dir.clone(),
            stimulus_gains: Vec::new(),
        });
        inner.receiver = Some(host.to_string());
        inner.channels.clear();
        inner.active = Some(Active::Usb { sweep: Box::new(sweep), work_dir });
        self.active.store(true, std::sync::atomic::Ordering::SeqCst);
        Ok(Self::view_of(&inner))
    }

    /// Prepare a CoreELEC post-EQ verification session. Never modifies the AVR.
    pub async fn start_coreelec(&self, cfg: CoreelecStart) -> Result<SessionView, String> {
        self.await_bg_restore().await;
        let mut inner = self.inner.lock().await;
        if inner.active.is_some() {
            return Err("a session is already active".into());
        }
        let kodi_host = cfg.kodi_host.trim().to_string();
        if kodi_host.is_empty() {
            return Err("CoreELEC host is required".into());
        }
        let receiver_host = match cfg.receiver_host.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(h) => Some(h.parse::<IpAddr>().map_err(|_| format!("{h:?} is not an IP address"))?),
            None => None,
        };
        let work_dir = unique_session_dir(&self.work_root);
        std::fs::create_dir_all(&work_dir).map_err(|e| format!("{}: {e}", work_dir.display()))?;
        let atmos_speakers = cfg.atmos_speakers.filter(|v| !v.is_empty());
        let needs_atmos = atmos_speakers
            .as_ref()
            .is_some_and(|spks| spks.iter().any(|c| avrcal_sources::coreelec_sweep::truehd::is_atmos_object_speaker(c)));
        let explicit_clip_dir = cfg.atmos_clip_dir.filter(|s| !s.trim().is_empty()).map(PathBuf::from);
        let atmos_clip_dir = if let Some(dir) = explicit_clip_dir {
            Some(dir)
        } else if needs_atmos {
            let from_resource = self.resource_dir.as_ref().and_then(|res| {
                [res.join("resources/atmos-clips"), res.join("atmos-clips")]
                    .into_iter()
                    .find(|p| avrcal_sources::coreelec_sweep::truehd::has_clip_bank(p))
            });
            let bundled = Path::new(env!("CARGO_MANIFEST_DIR")).join("resources/atmos-clips");
            let resolved = from_resource
                .or_else(avrcal_sources::coreelec_sweep::truehd::default_clip_dir)
                .or_else(|| avrcal_sources::coreelec_sweep::truehd::has_clip_bank(&bundled).then_some(bundled));
            Some(
                resolved.ok_or_else(|| {
                    "AVR layout includes height/wide speakers, but the bundled TrueHD Atmos clip bank is missing".to_string()
                })?,
            )
        } else {
            None
        };
        let use_atmos = atmos_clip_dir.is_some();
        let avr_brand = cfg.avr_brand.unwrap_or_else(|| {
            if receiver_host.is_some() {
                AvrBrand::DenonMarantz
            } else {
                AvrBrand::Generic
            }
        });
        let sweep = CoreelecSweep::new(CoreelecSweepConfig {
            mode: cfg.mode,
            kodi: KodiConfig {
                host: kodi_host.clone(),
                port: cfg.kodi_port,
                username: cfg.kodi_user.filter(|s| !s.is_empty()),
                password: cfg.kodi_password.filter(|s| !s.is_empty()),
            },
            layout: cfg.layout,
            sweep_level_dbfs: cfg.sweep_level_dbfs,
            lfe_offset_db: cfg.lfe_offset_db,
            receiver_host,
            avr_brand,
            capture: CaptureConfig {
                device: cfg.device,
                rate: 48000,
                channel: cfg.channel,
                exclusive: cfg.exclusive,
            },
            calibration: cfg.calibration.map(PathBuf::from),
            cal_taps: 8192,
            work_dir: work_dir.clone(),
            atmos_clip_dir,
            atmos_speakers: if use_atmos { atmos_speakers } else { None },
            minidsp_units: cfg.minidsp_units,
        })?;
        inner.receiver = Some(match avr_brand {
            AvrBrand::DenonMarantz => format!("CoreELEC ({kodi_host}:{})", cfg.kodi_port),
            brand => format!("{} via Kodi ({kodi_host}:{})", brand.display_name(), cfg.kodi_port),
        });
        inner.channels = sweep.channels();
        inner.active = Some(Active::Coreelec { sweep: Box::new(sweep), work_dir, mode: cfg.mode });
        self.active.store(true, std::sync::atomic::Ordering::SeqCst);
        Ok(Self::view_of(&inner))
    }

    /// Move a position's capture folder aside to `work_dir/failed/`.
    fn stash_capture(inner: &mut Inner, position: u32) {
        let pair = match &inner.active {
            Some(Active::Usb { sweep, work_dir }) => Some((sweep.capture_folder(position), work_dir)),
            Some(Active::Coreelec { sweep, work_dir, .. }) => Some((sweep.capture_folder(position), work_dir)),
            _ => None,
        };
        if let Some((from, work_dir)) = pair
            && from.exists()
        {
            let failed = work_dir.join("failed");
            let _ = std::fs::create_dir_all(&failed);
            let to = (1..).map(|n| failed.join(format!("pos{position}-{n}"))).find(|p| !p.exists()).unwrap();
            if std::fs::rename(&from, &to).is_ok() {
                inner.failed.push(to);
            }
        }
    }

    /// Measure (or re-measure) one position.
    pub async fn measure(&self, position: u32, on_event: &mut (dyn FnMut(Event) + Send)) -> Result<SessionView, String> {
        self.await_bg_restore().await;
        let mut inner = self.inner.lock().await;
        if inner.active.is_none() {
            return Err("no session; start one first".into());
        }
        if let Some(why) = &inner.ended {
            return Err(format!("the session has ended ({why}); start again"));
        }
        if inner.positions.restore_blocked() {
            return Err("the receiver was not restored; check it and confirm first".into());
        }
        let needs_level = match &inner.active {
            Some(Active::Usb { .. }) => true,
            Some(Active::Coreelec { sweep, .. }) => sweep.has_receiver(),
            _ => false,
        };
        if needs_level && inner.level.is_none() && !inner.level_skipped {
            return Err("run the level check first".into());
        }
        if !inner.positions.contains(position) && inner.positions.next_position() != Some(position) {
            return Err(format!("position {} is not the next one to measure", position + 1));
        }
        let audyssey = matches!(inner.active, Some(Active::Audyssey { .. }));
        if audyssey && position == 0 && !inner.positions.views().is_empty() {
            return Err("re-measuring position 1 restarts the session; use restart".into());
        }
        if inner.positions.is_failed(position) {
            Self::stash_capture(&mut inner, position);
        }
        let (tx, rx) = watch::channel(false);
        *self.cancel.lock().unwrap() = Some(tx);
        let result = match inner.active.as_mut() {
            Some(Active::Audyssey { mic, .. }) => mic.measure_position(position, on_event, rx).await,
            Some(Active::Usb { sweep, .. }) => sweep.measure_position(position, on_event, rx).await,
            Some(Active::Coreelec { sweep, .. }) => sweep.measure_position(position, on_event, rx).await,
            None => unreachable!("checked above"),
        };
        *self.cancel.lock().unwrap() = None;
        match result {
            Ok(report) => {
                inner.positions.record(report);
                Self::auto_persist_locked(&inner);
                Ok(Self::view_of(&inner))
            }
            Err(e) => {
                if audyssey {
                    // The Audyssey source ends on a cancel or an error.
                    inner.ended = Some(e.to_string());
                }
                Err(e.to_string())
            }
        }
    }

    /// USB mic / CoreELEC: one level-check run at `level_db` with `gains`.
    pub async fn level_step(&self, level_db: f64, gains: Vec<(i32, f64)>, on_event: &mut (dyn FnMut(Event) + Send)) -> Result<LevelStep, String> {
        self.await_bg_restore().await;
        let mut inner = self.inner.lock().await;
        if inner.positions.restore_blocked() {
            return Err("the receiver was not restored; check it and confirm first".into());
        }
        inner.level_steps += 1;
        let step = inner.level_steps;
        let (tx, rx) = watch::channel(false);
        *self.cancel.lock().unwrap() = Some(tx);
        let result = match inner.active.as_mut() {
            Some(Active::Usb { sweep, .. }) => sweep.level_step(step, level_db, &gains, on_event, rx).await,
            Some(Active::Coreelec { sweep, .. }) => {
                if !sweep.has_receiver() {
                    *self.cancel.lock().unwrap() = None;
                    return Err("auto level check requires a receiver IP".into());
                }
                sweep.level_step(step, level_db, &gains, on_event, rx).await
            }
            _ => {
                *self.cancel.lock().unwrap() = None;
                return Err("the level check is for a USB-mic or CoreELEC session".into());
            }
        };
        *self.cancel.lock().unwrap() = None;
        let r = result.map_err(|e| e.to_string())?;
        if r.receiver_restored == Some(false) {
            inner.positions.block_restore();
        }
        Ok(r)
    }

    /// USB mic / CoreELEC: measure positions at this volume and these stimulus gains.
    pub async fn use_level(&self, level_db: f64, gains: Vec<(i32, f64)>) -> Result<SessionView, String> {
        let mut inner = self.inner.lock().await;
        match inner.active.as_mut() {
            Some(Active::Usb { sweep, .. }) => sweep.set_level(level_db, gains.clone()).map_err(|e| e.to_string())?,
            Some(Active::Coreelec { sweep, .. }) => sweep.set_level(level_db, gains.clone()).map_err(|e| e.to_string())?,
            _ => return Err("the level applies to a USB-mic or CoreELEC session".into()),
        }
        inner.level = Some((level_db, gains));
        inner.level_skipped = false;
        Ok(Self::view_of(&inner))
    }

    /// Audyssey: stream live subwoofer SPL readings (`START_LVLM`) until cancelled.
    pub async fn audyssey_sub_level(
        &self,
        sub: u8,
        on_event: &mut (dyn FnMut(Event) + Send),
    ) -> Result<(), String> {
        self.await_bg_restore().await;
        let mut inner = self.inner.lock().await;
        let (tx, rx) = watch::channel(false);
        *self.cancel.lock().unwrap() = Some(tx);
        let result = match inner.active.as_mut() {
            Some(Active::Audyssey { mic, .. }) => {
                mic.level_match_sub(sub, |db| on_event(Event::Level { peak_dbfs: db }), rx).await
            }
            _ => {
                *self.cancel.lock().unwrap() = None;
                return Err("subwoofer level matching is for an Audyssey session".into());
            }
        };
        *self.cancel.lock().unwrap() = None;
        result.map_err(|e| e.to_string())
    }

    /// Skip auto level check (or finish Audyssey sub level matching) and move to measuring.
    pub async fn skip_level(&self) -> Result<SessionView, String> {
        let mut inner = self.inner.lock().await;
        match inner.active.as_mut() {
            Some(Active::Audyssey { .. }) => {
                inner.level_skipped = true;
            }
            Some(Active::Coreelec { sweep, .. }) => {
                sweep.use_current_volume();
                inner.level = None;
                inner.level_skipped = true;
            }
            Some(Active::Usb { sweep, .. }) => {
                let host = sweep.host();
                let cur_db = avrcal_denon::Denon::new(host.to_string())
                    .master_volume()
                    .await
                    .ok()
                    .and_then(|mv| avrcal_denon::db_from_mv(&mv))
                    .map(|v| ((v * 2.0).round() / 2.0).clamp(avrcal_sources::receiver_sweep::MIN_LEVEL_DB, avrcal_sources::receiver_sweep::MAX_LEVEL_DB))
                    .unwrap_or(-35.0);
                sweep.set_level(cur_db, Vec::new()).map_err(|e| e.to_string())?;
                inner.level = Some((cur_db, Vec::new()));
                inner.level_skipped = true;
            }
            None => return Err("no active session".into()),
        }
        Ok(Self::view_of(&inner))
    }

    /// Cancel the measurement in progress, if any.
    pub fn cancel(&self) {
        if let Some(tx) = self.cancel.lock().unwrap().as_ref() {
            let _ = tx.send(true);
        }
    }

    /// Audyssey: leave measurement mode, enter it again, forget all positions
    /// (re-measuring position 1).
    pub async fn restart(&self) -> Result<SessionView, String> {
        self.await_bg_restore().await;
        let mut inner = self.inner.lock().await;
        let Some(Active::Audyssey { host, port, .. }) = &inner.active else {
            return Err("restart applies to an Audyssey-mic session".into());
        };
        let (host, port) = (host.clone(), *port);
        if let Some(Active::Audyssey { mic, .. }) = inner.active.take() {
            mic.close().await.map_err(|e| e.to_string())?;
        }
        inner.positions.clear();
        inner.ended = None;
        Self::start_audyssey_locked(&self.work_root, &mut inner, &host, port).await?;
        Ok(Self::view_of(&inner))
    }

    /// Forget a position (not position 1); a USB capture is kept under `failed/`.
    pub async fn delete_position(&self, position: u32) -> Result<SessionView, String> {
        let mut inner = self.inner.lock().await;
        inner.positions.delete(position)?;
        Self::stash_capture(&mut inner, position);
        match inner.active.as_mut() {
            Some(Active::Usb { sweep, .. }) => sweep.remove_position(position),
            Some(Active::Coreelec { sweep, .. }) => sweep.remove_position(position),
            _ => {}
        }
        Self::auto_persist_locked(&inner);
        Ok(Self::view_of(&inner))
    }

    /// The user has checked the receiver after a failed restore.
    pub async fn ack_restore(&self) -> SessionView {
        let mut inner = self.inner.lock().await;
        inner.positions.ack_restore();
        Self::view_of(&inner)
    }

    /// Extract the active session's [`MeasurementSet`] and a human-readable title.
    pub async fn measurement_set(&self) -> Result<(avrcal_measurement::MeasurementSet, String), String> {
        let inner = self.inner.lock().await;
        let mut set = match &inner.active {
            Some(Active::Audyssey { mic, .. }) => mic.measurement_set(),
            Some(Active::Usb { sweep, .. }) => sweep.measurement_set(),
            Some(Active::Coreelec { sweep, .. }) => sweep.measurement_set(),
            None => return Err("no active session".into()),
        }
        .map_err(|e| e.to_string())?;
        Self::enrich_set(&inner, &mut set);
        let title = set
            .manifest
            .label
            .clone()
            .or_else(|| inner.receiver.clone())
            .unwrap_or_else(|| "Current session".into());
        Ok((set, title))
    }

    /// Release the receiver from measurement / raw mode in the background
    /// (Audyssey `EXIT_AUDMD` or Dirac/CoreELEC `avr_raw::restore`) while
    /// keeping the captured responses available for Review and Save.
    pub async fn release_receiver(&self) -> SessionView {
        let (view, pending_raw, pending_audyssey, pending_minidsp) = {
            let mut inner = self.inner.lock().await;
            let (raw, audy, mdsp) = match inner.active.as_mut() {
                Some(Active::Audyssey { mic, .. }) => (None, mic.take_session(), Vec::new()),
                Some(Active::Usb { sweep, .. }) => (sweep.take_raw_restore(), None, Vec::new()),
                Some(Active::Coreelec { sweep, .. }) => (sweep.take_raw_restore(), None, sweep.take_minidsp_restore()),
                None => (None, None, Vec::new()),
            };
            (Self::view_of(&inner), raw, audy, mdsp)
        };
        self.spawn_bg_restore(pending_raw).await;
        self.spawn_bg_audyssey_exit(pending_audyssey).await;
        self.spawn_bg_minidsp_restore(pending_minidsp).await;
        view
    }

    /// Build interactive review analytics for the active session's usable positions.
    /// Kicks off non-blocking background AVR restoration / Audyssey exit so the
    /// graphs appear immediately while the receiver returns to normal.
    pub async fn review(&self) -> Result<ReviewData, String> {
        let (set, title, pending_raw, pending_audyssey, pending_minidsp) = {
            let mut inner = self.inner.lock().await;
            let mut set = match &inner.active {
                Some(Active::Audyssey { mic, .. }) => mic.measurement_set(),
                Some(Active::Usb { sweep, .. }) => sweep.measurement_set(),
                Some(Active::Coreelec { sweep, .. }) => sweep.measurement_set(),
                None => return Err("no active session".into()),
            }
            .map_err(|e| e.to_string())?;
            Self::enrich_set(&inner, &mut set);
            let title = inner.receiver.clone().unwrap_or_else(|| "Current session".into());
            let (raw, audy, mdsp) = match inner.active.as_mut() {
                Some(Active::Audyssey { mic, .. }) => (None, mic.take_session(), Vec::new()),
                Some(Active::Usb { sweep, .. }) => (sweep.take_raw_restore(), None, Vec::new()),
                Some(Active::Coreelec { sweep, .. }) => (sweep.take_raw_restore(), None, sweep.take_minidsp_restore()),
                None => (None, None, Vec::new()),
            };
            (set, title, raw, audy, mdsp)
        };
        self.spawn_bg_restore(pending_raw).await;
        self.spawn_bg_audyssey_exit(pending_audyssey).await;
        self.spawn_bg_minidsp_restore(pending_minidsp).await;
        Ok(build_review(&set, title))
    }

    /// Write the set (positions renumbered), the chosen exports, and the USB captures.
    /// Releases the receiver in the background so saving never blocks the UI.
    pub async fn save(&self, dir: &Path, overwrite: bool, exports: &Exports) -> Result<SaveResult, String> {
        let (res, pending_raw, pending_audyssey, pending_minidsp) = {
            let mut inner = self.inner.lock().await;
            let (set, captures) = match &inner.active {
                Some(Active::Audyssey { mic, .. }) => (mic.measurement_set(), Vec::new()),
                Some(Active::Usb { sweep, .. }) => {
                    let caps = inner.positions.renumbering().iter().map(|(old, _)| (*old, sweep.capture_folder(*old))).collect();
                    (sweep.measurement_set(), caps)
                }
                Some(Active::Coreelec { sweep, .. }) => {
                    let caps = inner.positions.renumbering().iter().map(|(old, _)| (*old, sweep.capture_folder(*old))).collect();
                    (sweep.measurement_set(), caps)
                }
                None => return Err("no session to save".into()),
            };
            let mut set = set.map_err(|e| e.to_string())?;
            Self::enrich_set(&inner, &mut set);
            let res = save(set, &inner.positions.renumbering(), dir, overwrite, &captures, &inner.failed, exports)?;
            let (raw, audy, mdsp) = match inner.active.as_mut() {
                Some(Active::Audyssey { mic, .. }) => (None, mic.take_session(), Vec::new()),
                Some(Active::Usb { sweep, .. }) => (sweep.take_raw_restore(), None, Vec::new()),
                Some(Active::Coreelec { sweep, .. }) => (sweep.take_raw_restore(), None, sweep.take_minidsp_restore()),
                None => (None, None, Vec::new()),
            };
            (res, raw, audy, mdsp)
        };
        self.spawn_bg_restore(pending_raw).await;
        self.spawn_bg_audyssey_exit(pending_audyssey).await;
        self.spawn_bg_minidsp_restore(pending_minidsp).await;
        Ok(res)
    }

    /// Close the source (restoring raw AVR state in the background) and forget the session.
    pub async fn end(&self) -> Result<(), String> {
        let active = {
            let mut inner = self.inner.lock().await;
            let active = inner.active.take();
            *inner = Inner::default();
            self.active.store(false, std::sync::atomic::Ordering::SeqCst);
            active
        };
        match active {
            Some(Active::Audyssey { mic, .. }) => mic.close().await.map_err(|e| e.to_string()),
            Some(Active::Usb { mut sweep, .. }) => {
                let pending = sweep.take_raw_restore();
                self.spawn_bg_restore(pending).await;
                sweep.close().await.map_err(|e| e.to_string())
            }
            Some(Active::Coreelec { mut sweep, .. }) => {
                let pending = sweep.take_raw_restore();
                let pending_mdsp = sweep.take_minidsp_restore();
                self.spawn_bg_restore(pending).await;
                self.spawn_bg_minidsp_restore(pending_mdsp).await;
                sweep.close().await.map_err(|e| e.to_string())
            }
            None => Ok(()),
        }
    }

    /// For the window closing: cancel, close the active source, and wait for any
    /// background AVR restoration to finish so the receiver is never left in raw mode.
    pub async fn shutdown(&self) {
        self.cancel();
        let _ = self.end().await;
        self.await_bg_restore().await;
    }
}
