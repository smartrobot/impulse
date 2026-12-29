//! The Tauri commands: thin wrappers over [`crate::controller::Controller`],
//! discovery and the capture library. Errors cross as the library's text.

use crate::app_bridge::{self, ScopedFiles};
use crate::apps::{AppManager, AppPermission, InstalledApp};
use crate::controller::{Controller, CoreelecStart, SessionView, UsbStart};
use crate::dsp_api::{ActiveMeasurementMeta, DspRuntime};
use crate::forge::{AppUpdateInfo, SelfUpdateInfo, check_self_update};
use crate::library::{
    CalibrationLibrary, LibraryCalibrationEntry, LibraryMeasurementEntry, MeasurementLibrary, MeasurementMetaPatch,
};
use crate::protocol;
use crate::review::{ReviewData, build_review};
use crate::save::{Exports, SaveResult};
use crate::upload::{
    AudysseyUploadRequest, AvrUploadStatus, DiracUploadRequest, UploadExecutionResult, UploadPackagePreview,
};
use avrcal_capture::{CaptureConfig, Recorder, StreamInfo};
use avrcal_measurement::MeasurementRole;
use avrcal_sources::coreelec_sweep::discovery::{CoreelecDevice, discover_coreelec as mdns_discover_coreelec};
use avrcal_sources::coreelec_sweep::kodi::{KodiClient, KodiConfig};
use serde::Serialize;
use std::net::IpAddr;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager, State};

/// The page listens for measurement events under this name.
pub const MEASURE_EVENT: &str = "measure-event";
/// The page listens for AVR upload progress events under this name.
pub const UPLOAD_EVENT: &str = "upload-event";
/// Emitted when a hosted app stages a calibration package for the Upload tab.
pub const UPLOAD_STAGED_EVENT: &str = "upload-staged";

#[derive(Debug, Clone, Serialize, ts_rs::TS)]
pub struct ReceiverInfo {
    pub host: String,
    pub name: Option<String>,
    pub model: Option<String>,
    pub manufacturer: Option<String>,
    pub brand: avrcal_discovery::Brand,
    pub dirac_port: Option<u16>,
    pub dirac_rest_port: Option<u16>,
    pub audyssey_port: Option<u16>,
    pub control_protocol: Option<avrcal_discovery::ControlProtocol>,
    pub control_port: Option<u16>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DeviceInfo {
    pub name: String,
    pub id: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct MicCheck {
    pub stream: StreamInfo,
    pub frames: u64,
    pub seconds: f64,
    pub peak_dbfs: f64,
    pub clipped: u64,
    pub integrity_ok: bool,
    pub errors: Vec<String>,
}

/// SSDP discovery, everywhere or at one IP.
pub async fn discover_impl(host: Option<String>) -> Result<Vec<ReceiverInfo>, String> {
    let opts = match host.as_deref().map(str::trim).filter(|h| !h.is_empty()) {
        Some(h) => {
            let ip: IpAddr = h.parse().map_err(|_| format!("{h:?} is not an IP address"))?;
            avrcal_discovery::Options::for_host(ip)
        }
        None => avrcal_discovery::Options::default(),
    };
    let found = avrcal_discovery::discover(&opts).await.map_err(|e| format!("discovery: {e}"))?;
    Ok(found
        .into_iter()
        .map(|r| ReceiverInfo {
            host: r.host.to_string(),
            name: r.name,
            model: r.model,
            manufacturer: r.manufacturer,
            brand: r.brand,
            dirac_port: r.dirac_port,
            dirac_rest_port: r.dirac_rest_port,
            audyssey_port: r.audyssey_port,
            control_protocol: r.control_protocol,
            control_port: r.control_port,
        })
        .collect())
}

/// Record a few seconds from the mic only (no receiver involved).
pub fn mic_check_impl(device: String, channel: u16, exclusive: bool, seconds: f64) -> Result<MicCheck, String> {
    let cfg = CaptureConfig { device, rate: 48000, channel, exclusive };
    let recorder = Recorder::start(&cfg).map_err(|e| format!("microphone: {e}"))?;
    let stream = recorder.stream().clone();
    let until = Instant::now() + Duration::from_secs_f64(seconds.clamp(0.1, 30.0));
    while Instant::now() < until && recorder.check().is_ok() {
        std::thread::sleep(Duration::from_millis(50));
    }
    let s = recorder.stop().summary;
    Ok(MicCheck {
        stream,
        frames: s.frames,
        seconds: s.frames as f64 / s.stream.rate.max(1) as f64,
        peak_dbfs: s.peak_dbfs,
        clipped: s.clipped_samples,
        integrity_ok: s.sample_integrity_ok,
        errors: s.errors,
    })
}

#[tauri::command]
pub async fn discover(host: Option<String>) -> Result<Vec<ReceiverInfo>, String> {
    discover_impl(host).await
}

/// The receiver's current master volume in dB (Denon/Marantz `MV`): the
/// volume you listen at, which is the volume to measure at.
#[tauri::command]
pub async fn receiver_volume(host: String) -> Result<f64, String> {
    let mv = avrcal_denon::Denon::new(host.clone()).master_volume().await.map_err(|e| format!("{host}: {e}"))?;
    avrcal_denon::db_from_mv(&mv).ok_or_else(|| format!("{host}: unexpected master volume {mv:?}"))
}

/// Read-only query of the AVR's configured speaker layout (beds, Front Wides,
/// Atmos heights, and SW1..SW4). Never enters measurement mode.
#[tauri::command]
pub async fn receiver_speakers(
    host: String,
    audyssey_port: Option<u16>,
    dirac_port: Option<u16>,
) -> Result<Vec<String>, String> {
    let ip: IpAddr = host.trim().parse().map_err(|_| format!("{host:?} is not an IP address"))?;
    avrcal_sources::coreelec_sweep::layout::query_speaker_layout(ip, audyssey_port, dirac_port).await
}

#[tauri::command]
pub async fn capture_devices() -> Result<Vec<DeviceInfo>, String> {
    tauri::async_runtime::spawn_blocking(avrcal_capture::list_devices)
        .await
        .map_err(|e| e.to_string())?
        .map(|v| v.into_iter().map(|(name, id)| DeviceInfo { name, id }).collect())
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn mic_check(device: String, channel: u16, exclusive: bool, seconds: f64) -> Result<MicCheck, String> {
    tauri::async_runtime::spawn_blocking(move || mic_check_impl(device, channel, exclusive, seconds))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn start_audyssey(c: State<'_, Controller>, host: String, port: u16) -> Result<SessionView, String> {
    c.start_audyssey(&host, port).await
}

#[tauri::command]
pub async fn start_usb(c: State<'_, Controller>, cfg: UsbStart) -> Result<SessionView, String> {
    c.start_usb(cfg).await
}

/// Test connectivity to a CoreELEC / Kodi JSON-RPC web server.
pub async fn test_coreelec_impl(
    host: String,
    port: u16,
    user: Option<String>,
    password: Option<String>,
) -> Result<String, String> {
    let host = host.trim().to_string();
    if host.is_empty() {
        return Err("enter a CoreELEC IP address or hostname".into());
    }
    let client = KodiClient::new(KodiConfig {
        host,
        port,
        username: user.filter(|s| !s.is_empty()),
        password: password.filter(|s| !s.is_empty()),
    });
    let pong = client.ping().await.map_err(|e| e.to_string())?;
    let info = client.application_info().await.ok();
    Ok(match info {
        Some(name) => format!("{name} ({pong})"),
        None => pong,
    })
}

#[tauri::command]
pub async fn discover_coreelec() -> Result<Vec<CoreelecDevice>, String> {
    mdns_discover_coreelec(Duration::from_millis(1600))
        .await
        .map_err(|e| format!("CoreELEC discovery: {e}"))
}

#[tauri::command]
pub async fn test_coreelec(
    host: String,
    port: u16,
    user: Option<String>,
    password: Option<String>,
) -> Result<String, String> {
    test_coreelec_impl(host, port, user, password).await
}

#[tauri::command]
pub async fn start_coreelec(c: State<'_, Controller>, cfg: CoreelecStart) -> Result<SessionView, String> {
    c.start_coreelec(cfg).await
}

#[tauri::command]
pub async fn measure(app: AppHandle, c: State<'_, Controller>, position: u32) -> Result<SessionView, String> {
    c.measure(position, &mut |e| {
        let _ = app.emit(MEASURE_EVENT, &e);
    })
    .await
}

#[tauri::command]
pub async fn level_step(app: AppHandle, c: State<'_, Controller>, level_db: f64, gains: Vec<(i32, f64)>) -> Result<avrcal_sources::receiver_sweep::LevelStep, String> {
    c.level_step(level_db, gains, &mut |e| {
        let _ = app.emit(MEASURE_EVENT, &e);
    })
    .await
}

#[tauri::command]
pub async fn use_level(c: State<'_, Controller>, level_db: f64, gains: Vec<(i32, f64)>) -> Result<SessionView, String> {
    c.use_level(level_db, gains).await
}

#[tauri::command]
pub async fn show_main_window(app: AppHandle) {
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.show();
        let _ = win.set_focus();
    }
}

#[tauri::command]
pub async fn skip_level(c: State<'_, Controller>) -> Result<SessionView, String> {
    c.skip_level().await
}

#[tauri::command]
pub async fn audyssey_sub_level(app: AppHandle, c: State<'_, Controller>, sub: u8) -> Result<(), String> {
    c.audyssey_sub_level(sub, &mut |e| {
        let _ = app.emit(MEASURE_EVENT, &e);
    })
    .await
}

#[tauri::command]
pub fn cancel(c: State<'_, Controller>) {
    c.cancel();
}

#[tauri::command]
pub async fn restart(c: State<'_, Controller>) -> Result<SessionView, String> {
    c.restart().await
}

#[tauri::command]
pub async fn delete_position(c: State<'_, Controller>, position: u32) -> Result<SessionView, String> {
    c.delete_position(position).await
}

#[tauri::command]
pub async fn ack_restore(c: State<'_, Controller>) -> Result<SessionView, String> {
    Ok(c.ack_restore().await)
}

#[tauri::command]
pub async fn release_receiver(c: State<'_, Controller>) -> Result<SessionView, String> {
    Ok(c.release_receiver().await)
}

#[tauri::command]
pub async fn save(c: State<'_, Controller>, dir: String, overwrite: bool, exports: Exports) -> Result<SaveResult, String> {
    c.save(&PathBuf::from(dir), overwrite, &exports).await
}

#[tauri::command]
pub async fn session_review(c: State<'_, Controller>) -> Result<ReviewData, String> {
    c.review().await
}

#[tauri::command]
pub async fn load_review(dir: String) -> Result<ReviewData, String> {
    let path = PathBuf::from(&dir);
    let set = avrcal_measurement::MeasurementSet::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let title = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or(dir);
    Ok(build_review(&set, title))
}

#[tauri::command]
pub async fn load_session_to_workspace(
    c: State<'_, Controller>,
    dsp: State<'_, DspRuntime>,
) -> Result<ActiveMeasurementMeta, String> {
    let (set, title) = c.measurement_set().await?;
    Ok(dsp.load_measurement_set(&set, title))
}

#[tauri::command]
pub async fn load_dir_to_workspace(
    dsp: State<'_, DspRuntime>,
    dir: String,
) -> Result<ActiveMeasurementMeta, String> {
    let path = PathBuf::from(&dir);
    let set = avrcal_measurement::MeasurementSet::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let title = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or(dir);
    Ok(dsp.load_measurement_set(&set, title))
}

#[tauri::command]
pub async fn list_library_measurements(
    measurements: State<'_, MeasurementLibrary>,
) -> Result<Vec<LibraryMeasurementEntry>, String> {
    let lib = measurements.inner().clone();
    tauri::async_runtime::spawn_blocking(move || lib.list())
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn load_library_measurement(
    measurements: State<'_, MeasurementLibrary>,
    dsp: State<'_, DspRuntime>,
    id: String,
    prefix: Option<String>,
) -> Result<ActiveMeasurementMeta, String> {
    let lib = measurements.inner().clone();
    let rt = dsp.inner().clone();
    let pfx = prefix.unwrap_or_default();
    tauri::async_runtime::spawn_blocking(move || {
        let (set, entry) = lib.read_set(&id)?;
        Ok(rt.load_measurement_set_with_options(&set, entry.label, Some(entry.id), &pfx, true))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn update_measurement_meta(
    measurements: State<'_, MeasurementLibrary>,
    id: String,
    patch: MeasurementMetaPatch,
) -> Result<LibraryMeasurementEntry, String> {
    let lib = measurements.inner().clone();
    tauri::async_runtime::spawn_blocking(move || lib.update_meta(&id, patch))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn import_measurement_dir(
    measurements: State<'_, MeasurementLibrary>,
    dir: String,
    label: Option<String>,
    role: Option<MeasurementRole>,
) -> Result<LibraryMeasurementEntry, String> {
    let lib = measurements.inner().clone();
    tauri::async_runtime::spawn_blocking(move || lib.import_dir(&PathBuf::from(dir), label.as_deref(), role))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn delete_library_measurement(
    measurements: State<'_, MeasurementLibrary>,
    id: String,
) -> Result<(), String> {
    let lib = measurements.inner().clone();
    tauri::async_runtime::spawn_blocking(move || lib.delete(&id))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn list_library_calibrations(
    calibrations: State<'_, CalibrationLibrary>,
) -> Result<Vec<LibraryCalibrationEntry>, String> {
    let lib = calibrations.inner().clone();
    tauri::async_runtime::spawn_blocking(move || lib.list())
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn delete_library_calibration(
    calibrations: State<'_, CalibrationLibrary>,
    id: String,
) -> Result<(), String> {
    let lib = calibrations.inner().clone();
    tauri::async_runtime::spawn_blocking(move || lib.delete(&id))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn end_session(c: State<'_, Controller>) -> Result<(), String> {
    c.end().await
}

#[tauri::command]
pub async fn session_view(c: State<'_, Controller>) -> Result<SessionView, String> {
    Ok(c.view().await)
}

#[derive(Debug, Clone, Serialize)]
pub struct ToolkitInfo {
    pub protocol: String,
    pub transport: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct AppEntryView {
    #[serde(flatten)]
    pub app: InstalledApp,
    pub url: String,
}

fn app_view(app: InstalledApp) -> AppEntryView {
    let url = protocol::app_url(&app.id);
    AppEntryView { app, url }
}

#[tauri::command]
pub fn toolkit_info() -> ToolkitInfo {
    ToolkitInfo {
        protocol: protocol::protocol_origin().to_string(),
        transport: "tauri-ipc".to_string(),
    }
}

#[tauri::command]
pub fn list_apps(apps: State<'_, AppManager>) -> Vec<AppEntryView> {
    apps.list().into_iter().map(app_view).collect()
}

#[tauri::command]
pub async fn install_app_url(
    apps: State<'_, AppManager>,
    url: String,
    name: Option<String>,
) -> Result<AppEntryView, String> {
    let app = apps.install_from_url(&url, name.as_deref()).await?;
    Ok(app_view(app))
}

#[tauri::command]
pub async fn install_app_path(
    apps: State<'_, AppManager>,
    path: String,
    name: Option<String>,
) -> Result<AppEntryView, String> {
    let mgr = apps.inner().clone();
    let app = tauri::async_runtime::spawn_blocking(move || mgr.install_from_path(&PathBuf::from(path), name.as_deref()))
        .await
        .map_err(|e| e.to_string())??;
    Ok(app_view(app))
}

#[tauri::command]
pub async fn link_app_dir(
    apps: State<'_, AppManager>,
    path: String,
    name: Option<String>,
) -> Result<AppEntryView, String> {
    let mgr = apps.inner().clone();
    let app = tauri::async_runtime::spawn_blocking(move || mgr.link_local_dir(&PathBuf::from(path), name.as_deref()))
        .await
        .map_err(|e| e.to_string())??;
    Ok(app_view(app))
}

#[tauri::command]
pub async fn check_impulse_update() -> Result<SelfUpdateInfo, String> {
    check_self_update().await
}

#[tauri::command]
pub fn open_external_url(url: String) -> Result<(), String> {
    let parsed = reqwest::Url::parse(url.trim()).map_err(|e| format!("invalid URL: {e}"))?;
    if !matches!(parsed.scheme(), "https" | "http") {
        return Err("only http:// and https:// URLs can be opened".into());
    }
    let clean = parsed.as_str();
    #[cfg(target_os = "linux")]
    let mut cmd = {
        let mut c = std::process::Command::new("xdg-open");
        c.arg(clean);
        c
    };
    #[cfg(target_os = "macos")]
    let mut cmd = {
        let mut c = std::process::Command::new("open");
        c.arg(clean);
        c
    };
    #[cfg(target_os = "windows")]
    let mut cmd = {
        let mut c = std::process::Command::new("rundll32");
        c.args(["url.dll,FileProtocolHandler", clean]);
        c
    };
    cmd.spawn().map_err(|e| format!("failed to open browser: {e}"))?;
    Ok(())
}

#[tauri::command]
pub async fn check_app_updates(apps: State<'_, AppManager>) -> Result<Vec<AppUpdateInfo>, String> {
    Ok(apps.check_updates().await)
}

#[tauri::command]
pub async fn refresh_app(apps: State<'_, AppManager>, id: String) -> Result<AppEntryView, String> {
    let app = apps.refresh_from_url(&id).await?;
    Ok(app_view(app))
}

#[tauri::command]
pub fn remove_app(apps: State<'_, AppManager>, id: String) -> Result<(), String> {
    apps.remove(&id)
}

#[tauri::command]
pub fn set_app_permissions(
    apps: State<'_, AppManager>,
    id: String,
    permissions: Vec<AppPermission>,
) -> Result<AppEntryView, String> {
    let updated = apps.set_permissions(&id, permissions)?;
    Ok(app_view(updated))
}

/// Capability-gated entrypoint invoked by hosted HTML/bundle apps via the Impulse bridge.
#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub async fn app_bridge_call(
    app: AppHandle,
    apps: State<'_, AppManager>,
    dsp: State<'_, DspRuntime>,
    controller: State<'_, Controller>,
    files: State<'_, ScopedFiles>,
    measurements: State<'_, MeasurementLibrary>,
    calibrations: State<'_, CalibrationLibrary>,
    app_id: String,
    namespace: String,
    op: String,
    payload: serde_json::Value,
) -> Result<serde_json::Value, String> {
    app_bridge::execute_call(
        &app,
        &apps,
        &dsp,
        &controller,
        &files,
        &measurements,
        &calibrations,
        &app_id,
        &namespace,
        &op,
        payload,
    )
    .await
}

#[tauri::command]
pub fn open_app_window(
    app: AppHandle,
    apps: State<'_, AppManager>,
    id: String,
) -> Result<(), String> {
    use tauri::{Manager, WebviewUrl, WebviewWindowBuilder};
    let meta = apps.get(&id).ok_or_else(|| format!("app {id:?} not found"))?;
    // Tauri window labels permit only [a-zA-Z0-9-_:\/]; sanitize dots from reverse-domain IDs.
    let safe_label: String = meta
        .id
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '-' })
        .collect();
    let label = format!("app-{safe_label}");
    if let Some(existing) = app.get_webview_window(&label) {
        let _ = existing.show();
        let _ = existing.set_focus();
        return Ok(());
    }
    let route = PathBuf::from(format!("index.html?runApp={}", meta.id));
    WebviewWindowBuilder::new(&app, &label, WebviewUrl::App(route))
        .title(format!("Impulse — {}", meta.name))
        .inner_size(1100.0, 760.0)
        .theme(Some(tauri::Theme::Dark))
        .background_color(tauri::window::Color(10, 10, 11, 255))
        .additional_browser_args("--disable-direct-composition")
        .build()
        .map_err(|e| format!("failed to open app window: {e}"))?;
    Ok(())
}

#[tauri::command]
pub async fn inspect_avr_upload_status(
    host: String,
    audyssey_port: Option<u16>,
    dirac_port: Option<u16>,
    dirac_rest_port: Option<u16>,
) -> Result<AvrUploadStatus, String> {
    let ip: IpAddr = host.trim().parse().map_err(|_| format!("{host:?} is not an IP address"))?;
    Ok(crate::upload::inspect_avr_upload_status(ip, audyssey_port, dirac_port, dirac_rest_port).await)
}

#[tauri::command]
pub async fn inspect_upload_file(
    path: String,
    options: Option<crate::upload::AudysseyCompileOptions>,
) -> Result<UploadPackagePreview, String> {
    tauri::async_runtime::spawn_blocking(move || {
        crate::upload::inspect_upload_file_with_options(&PathBuf::from(path), options.as_ref())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn upload_audyssey(app: AppHandle, req: AudysseyUploadRequest) -> Result<UploadExecutionResult, String> {
    crate::upload::execute_audyssey_upload(req, &mut |e| {
        let _ = app.emit(UPLOAD_EVENT, &e);
    })
    .await
}

#[tauri::command]
pub async fn upload_dirac(app: AppHandle, req: DiracUploadRequest) -> Result<UploadExecutionResult, String> {
    crate::upload::execute_dirac_upload(req, &mut |e| {
        let _ = app.emit(UPLOAD_EVENT, &e);
    })
    .await
}

#[tauri::command]
pub async fn probe_minidsp(host: String, port: Option<u16>) -> Result<Vec<avrcal_minidsp::ProbedDevice>, String> {
    crate::minidsp::probe_host(&host, port).await
}

#[tauri::command]
pub async fn minidsp_status(
    host: String,
    port: Option<u16>,
    device_index: usize,
) -> Result<avrcal_minidsp::DeviceStatus, String> {
    let client = avrcal_minidsp::MiniDspClient::new(host.trim(), port.unwrap_or(avrcal_minidsp::DEFAULT_PORT));
    client.status(device_index).await.map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn upload_minidsp(req: crate::minidsp::MiniDspUploadRequest) -> Result<crate::minidsp::MiniDspUploadResult, String> {
    crate::minidsp::execute_minidsp_upload(req).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn discover_rejects_a_bad_ip() {
        let err = discover_impl(Some("not-an-ip".into())).await.unwrap_err();
        assert!(err.contains("IP"), "{err}");
    }
}
