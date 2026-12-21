//! Rust-enforced capability bridge for hosted HTML/bundle apps.
//!
//! Every call from a hosted app passes through [`AppManager::has_permission`]
//! in Rust before touching measurements, user-picked files, or AVR hardware.

use crate::apps::{AppManager, AppPermission};
use crate::commands::{UPLOAD_STAGED_EVENT, discover_impl};
use crate::controller::Controller;
use crate::dsp_api::{DspRuntime, RemovedReply};
use crate::library::{
    CalibrationLibrary, LibraryCalibrationEntry, MeasurementLibrary, MeasurementMetaPatch, SaveCalibrationMeta,
    SaveMeasurementRequest,
};
use crate::review::build_review;
use crate::upload::{inspect_avr_upload_status, stage_upload_package};
use avrcal_audyssey::{AudysseyClient, DEFAULT_PORT as AUDYSSEY_DEFAULT_PORT};
use avrcal_denon::{Denon, db_from_mv, mv_from_db};
use avrcal_dirac::DiracClient;
use avrcal_measurement::{MeasurementRole, MeasurementSet};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use tauri::{AppHandle, Emitter};
use tauri_plugin_dialog::DialogExt;

/// Tracks filesystem paths explicitly chosen by the user via native pickers,
/// scoped per app id so an app can never read or write arbitrary paths on disk.
#[derive(Clone, Default)]
pub struct ScopedFiles {
    read_paths: Arc<RwLock<HashMap<String, HashSet<PathBuf>>>>,
    write_paths: Arc<RwLock<HashMap<String, HashSet<PathBuf>>>>,
    dir_paths: Arc<RwLock<HashMap<String, HashSet<PathBuf>>>>,
}

impl ScopedFiles {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn allow_read(&self, app_id: &str, path: PathBuf) {
        let key = normalize_path(&path);
        self.read_paths.write().unwrap().entry(app_id.to_string()).or_default().insert(key);
    }

    pub fn allow_write(&self, app_id: &str, path: PathBuf) {
        let key = normalize_path(&path);
        self.write_paths.write().unwrap().entry(app_id.to_string()).or_default().insert(key);
    }

    pub fn allow_dir(&self, app_id: &str, path: PathBuf) {
        let key = normalize_path(&path);
        self.dir_paths.write().unwrap().entry(app_id.to_string()).or_default().insert(key);
    }

    pub fn can_read(&self, app_id: &str, path: &Path) -> bool {
        let key = normalize_path(path);
        if self.read_paths.read().unwrap().get(app_id).is_some_and(|s| s.contains(&key)) {
            return true;
        }
        self.dir_paths
            .read()
            .unwrap()
            .get(app_id)
            .is_some_and(|dirs| dirs.iter().any(|d| key.starts_with(d)))
    }

    pub fn can_write(&self, app_id: &str, path: &Path) -> bool {
        let key = normalize_path(path);
        self.write_paths.read().unwrap().get(app_id).is_some_and(|s| s.contains(&key))
    }

    pub fn can_read_dir(&self, app_id: &str, dir: &Path) -> bool {
        let key = normalize_path(dir);
        self.dir_paths.read().unwrap().get(app_id).is_some_and(|s| s.contains(&key))
    }
}

fn normalize_path(p: &Path) -> PathBuf {
    std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

fn require_perm(apps: &AppManager, app_id: &str, perm: AppPermission) -> Result<(), String> {
    if apps.has_permission(app_id, perm) {
        Ok(())
    } else {
        let perm_name = serde_json::to_string(&perm).unwrap_or_else(|_| format!("{perm:?}"));
        Err(format!("permission denied: grant {perm_name} to this app in the Apps tab"))
    }
}

/// Execute one capability-gated call on behalf of `app_id`.
#[allow(clippy::too_many_arguments)]
pub async fn execute_call(
    app_handle: &AppHandle,
    apps: &AppManager,
    dsp: &DspRuntime,
    controller: &Controller,
    files: &ScopedFiles,
    measurements: &MeasurementLibrary,
    calibrations: &CalibrationLibrary,
    app_id: &str,
    namespace: &str,
    op: &str,
    payload: Value,
) -> Result<Value, String> {
    match namespace {
        "dsp" => {
            require_perm(apps, app_id, AppPermission::Dsp)?;
            let rt = dsp.clone();
            let op = op.to_string();
            tauri::async_runtime::spawn_blocking(move || rt.dispatch(&op, payload))
                .await
                .map_err(|e| e.to_string())?
        }
        "apps" => match op {
            "list" => serde_json::to_value(apps.list()).map_err(|e| e.to_string()),
            "permissions" => {
                let meta = apps.get(app_id).ok_or_else(|| format!("app {app_id:?} not found"))?;
                serde_json::to_value(AppPermissionsInfo {
                    id: meta.id,
                    requested: meta.requested_permissions,
                    granted: meta.granted_permissions,
                })
                .map_err(|e| e.to_string())
            }
            _ => Err(format!("unknown apps operation: {op:?}")),
        },
        "storage" => handle_storage(apps, app_id, op, payload),
        "files" => handle_files(app_handle, apps, files, app_id, op, payload).await,
        "measurements" => {
            handle_measurements(apps, dsp, controller, files, measurements, app_id, op, payload).await
        }
        "calibrations" => handle_calibrations(app_handle, apps, calibrations, app_id, op, payload).await,
        "session" => handle_session(apps, controller, app_id, op).await,
        "hardware" => handle_hardware(apps, app_id, op, payload).await,
        "upload" => handle_upload(app_handle, apps, calibrations, app_id, op, payload).await,
        other => Err(format!("unknown namespace: {other:?}")),
    }
}

#[derive(Serialize, ts_rs::TS)]
pub struct AppPermissionsInfo {
    pub id: String,
    pub requested: Vec<AppPermission>,
    pub granted: Vec<AppPermission>,
}

#[derive(Serialize, ts_rs::TS)]
pub struct PermissionRequestReply {
    pub permission: AppPermission,
    pub granted: bool,
}

#[derive(Serialize, ts_rs::TS)]
pub struct StorageSetReply {
    pub ok: bool,
}

#[derive(Serialize, ts_rs::TS)]
pub struct PathReply {
    pub path: String,
}

#[derive(Serialize, ts_rs::TS)]
pub struct ReadTextReply {
    pub path: String,
    pub content: String,
}

#[derive(Serialize, ts_rs::TS)]
pub struct WriteFileReply {
    pub path: String,
    pub bytes: usize,
}

#[derive(Serialize, ts_rs::TS)]
pub struct ReadBytesReply {
    pub path: String,
    pub base64: String,
    pub bytes: usize,
}

#[derive(Serialize, ts_rs::TS)]
pub struct DeletedReply {
    pub deleted: bool,
}

#[derive(Serialize, ts_rs::TS)]
pub struct CalibrationGetReply {
    pub entry: LibraryCalibrationEntry,
    pub payload: Value,
}

#[derive(Serialize, ts_rs::TS)]
pub struct StageUploadReply {
    pub staged: bool,
    pub path: String,
    pub target: String,
    pub title: String,
    pub channels: usize,
}

#[derive(Serialize, ts_rs::TS)]
pub struct DenonVolumeReply {
    pub mv: String,
    pub db: f64,
}

#[derive(Serialize, ts_rs::TS)]
pub struct DebugReply {
    pub debug: String,
}

#[derive(Deserialize, Default, ts_rs::TS)]
pub struct PickerRequest {
    #[ts(optional)]
    pub title: Option<String>,
    #[ts(optional)]
    pub default_name: Option<String>,
    #[ts(optional)]
    pub extensions: Option<Vec<String>>,
}

#[derive(Deserialize)]
struct PathRequest {
    path: String,
}

#[derive(Deserialize)]
struct WriteTextRequest {
    path: String,
    content: String,
}

#[derive(Deserialize)]
struct WriteBytesRequest {
    path: String,
    base64: String,
}

#[derive(Deserialize)]
struct StorageKeyRequest {
    key: String,
}

#[derive(Deserialize)]
struct StorageSetRequest {
    key: String,
    value: Value,
}

const MAX_BINARY_FILE_BYTES: usize = 50 * 1024 * 1024;

fn handle_storage(apps: &AppManager, app_id: &str, op: &str, payload: Value) -> Result<Value, String> {
    require_perm(apps, app_id, AppPermission::Dsp)?;
    match op {
        "get" => {
            let req: StorageKeyRequest = serde_json::from_value(payload).map_err(|e| format!("invalid key: {e}"))?;
            let value = apps.storage_get(app_id, &req.key)?;
            Ok(json!({ "key": req.key, "value": value }))
        }
        "set" => {
            let req: StorageSetRequest = serde_json::from_value(payload).map_err(|e| format!("invalid storage set: {e}"))?;
            apps.storage_set(app_id, &req.key, req.value)?;
            serde_json::to_value(StorageSetReply { ok: true }).map_err(|e| e.to_string())
        }
        "delete" => {
            let req: StorageKeyRequest = serde_json::from_value(payload).map_err(|e| format!("invalid key: {e}"))?;
            let removed = apps.storage_delete(app_id, &req.key)?;
            serde_json::to_value(RemovedReply { removed }).map_err(|e| e.to_string())
        }
        "keys" => {
            let keys = apps.storage_keys(app_id)?;
            Ok(json!({ "keys": keys }))
        }
        _ => Err(format!("unknown storage operation: {op:?}")),
    }
}

async fn handle_files(
    app_handle: &AppHandle,
    apps: &AppManager,
    files: &ScopedFiles,
    app_id: &str,
    op: &str,
    payload: Value,
) -> Result<Value, String> {
    require_perm(apps, app_id, AppPermission::Files)?;
    match op {
        "pick_file" => {
            let req: PickerRequest = serde_json::from_value(payload).unwrap_or_default();
            let handle = app_handle.clone();
            let chosen = tauri::async_runtime::spawn_blocking(move || {
                let mut dlg = handle.dialog().file();
                if let Some(t) = req.title.as_deref() {
                    dlg = dlg.set_title(t);
                }
                if let Some(exts) = req.extensions.as_ref()
                    && !exts.is_empty()
                {
                    let refs: Vec<&str> = exts.iter().map(String::as_str).collect();
                    dlg = dlg.add_filter("Files", &refs);
                }
                dlg.blocking_pick_file()
            })
            .await
            .map_err(|e| e.to_string())?;
            let Some(fp) = chosen else {
                return Ok(Value::Null);
            };
            let path = fp.into_path().map_err(|e| e.to_string())?;
            files.allow_read(app_id, path.clone());
            serde_json::to_value(PathReply { path: path.to_string_lossy().into_owned() }).map_err(|e| e.to_string())
        }
        "pick_directory" => {
            let req: PickerRequest = serde_json::from_value(payload).unwrap_or_default();
            let handle = app_handle.clone();
            let chosen = tauri::async_runtime::spawn_blocking(move || {
                let mut dlg = handle.dialog().file();
                if let Some(t) = req.title.as_deref() {
                    dlg = dlg.set_title(t);
                }
                dlg.blocking_pick_folder()
            })
            .await
            .map_err(|e| e.to_string())?;
            let Some(fp) = chosen else {
                return Ok(Value::Null);
            };
            let path = fp.into_path().map_err(|e| e.to_string())?;
            files.allow_dir(app_id, path.clone());
            serde_json::to_value(PathReply { path: path.to_string_lossy().into_owned() }).map_err(|e| e.to_string())
        }
        "pick_save_file" => {
            let req: PickerRequest = serde_json::from_value(payload).unwrap_or_default();
            let handle = app_handle.clone();
            let chosen = tauri::async_runtime::spawn_blocking(move || {
                let mut dlg = handle.dialog().file();
                if let Some(t) = req.title.as_deref() {
                    dlg = dlg.set_title(t);
                }
                if let Some(name) = req.default_name.as_deref() {
                    dlg = dlg.set_file_name(name);
                }
                if let Some(exts) = req.extensions.as_ref()
                    && !exts.is_empty()
                {
                    let refs: Vec<&str> = exts.iter().map(String::as_str).collect();
                    dlg = dlg.add_filter("Files", &refs);
                }
                dlg.blocking_save_file()
            })
            .await
            .map_err(|e| e.to_string())?;
            let Some(fp) = chosen else {
                return Ok(Value::Null);
            };
            let path = fp.into_path().map_err(|e| e.to_string())?;
            files.allow_write(app_id, path.clone());
            files.allow_read(app_id, path.clone());
            serde_json::to_value(PathReply { path: path.to_string_lossy().into_owned() }).map_err(|e| e.to_string())
        }
        "read_text" => {
            let req: PathRequest = serde_json::from_value(payload).map_err(|e| format!("invalid path: {e}"))?;
            read_scoped_text(files, app_id, Path::new(&req.path))
        }
        "write_text" => {
            let req: WriteTextRequest =
                serde_json::from_value(payload).map_err(|e| format!("invalid write payload: {e}"))?;
            write_scoped_text(files, app_id, Path::new(&req.path), &req.content)
        }
        "read_bytes" => {
            let req: PathRequest = serde_json::from_value(payload).map_err(|e| format!("invalid path: {e}"))?;
            read_scoped_bytes(files, app_id, Path::new(&req.path))
        }
        "write_bytes" => {
            let req: WriteBytesRequest =
                serde_json::from_value(payload).map_err(|e| format!("invalid write payload: {e}"))?;
            write_scoped_bytes(files, app_id, Path::new(&req.path), &req.base64)
        }
        _ => Err(format!("unknown files operation: {op:?}")),
    }
}

fn read_scoped_text(files: &ScopedFiles, app_id: &str, path: &Path) -> Result<Value, String> {
    if !files.can_read(app_id, path) {
        return Err("access denied: files can only be read after being chosen via impulse.files.pickFile/pickDirectory".into());
    }
    let content = std::fs::read_to_string(path).map_err(|e| format!("failed to read file: {e}"))?;
    serde_json::to_value(ReadTextReply { path: path.to_string_lossy().into_owned(), content })
        .map_err(|e| e.to_string())
}

fn write_scoped_text(files: &ScopedFiles, app_id: &str, path: &Path, content: &str) -> Result<Value, String> {
    if !files.can_write(app_id, path) {
        return Err("access denied: files can only be written to a path chosen via impulse.files.pickSaveFile".into());
    }
    std::fs::write(path, content).map_err(|e| format!("failed to write file: {e}"))?;
    serde_json::to_value(WriteFileReply { path: path.to_string_lossy().into_owned(), bytes: content.len() })
        .map_err(|e| e.to_string())
}

fn read_scoped_bytes(files: &ScopedFiles, app_id: &str, path: &Path) -> Result<Value, String> {
    if !files.can_read(app_id, path) {
        return Err("access denied: files can only be read after being chosen via impulse.files.pickFile/pickDirectory".into());
    }
    let meta = std::fs::metadata(path).map_err(|e| format!("failed to stat file: {e}"))?;
    if meta.len() as usize > MAX_BINARY_FILE_BYTES {
        return Err(format!("file exceeds {} MiB limit", MAX_BINARY_FILE_BYTES / (1024 * 1024)));
    }
    let bytes = std::fs::read(path).map_err(|e| format!("failed to read file: {e}"))?;
    let b64 = BASE64_STD.encode(&bytes);
    serde_json::to_value(ReadBytesReply {
        path: path.to_string_lossy().into_owned(),
        base64: b64,
        bytes: bytes.len(),
    })
    .map_err(|e| e.to_string())
}

fn write_scoped_bytes(files: &ScopedFiles, app_id: &str, path: &Path, b64: &str) -> Result<Value, String> {
    if !files.can_write(app_id, path) {
        return Err("access denied: files can only be written to a path chosen via impulse.files.pickSaveFile".into());
    }
    let bytes = BASE64_STD.decode(b64.trim()).map_err(|e| format!("invalid base64 payload: {e}"))?;
    if bytes.len() > MAX_BINARY_FILE_BYTES {
        return Err(format!("payload exceeds {} MiB limit", MAX_BINARY_FILE_BYTES / (1024 * 1024)));
    }
    std::fs::write(path, &bytes).map_err(|e| format!("failed to write file: {e}"))?;
    serde_json::to_value(WriteFileReply { path: path.to_string_lossy().into_owned(), bytes: bytes.len() })
        .map_err(|e| e.to_string())
}

#[derive(Deserialize, Default, ts_rs::TS)]
pub struct ListMeasurementsFilter {
    #[ts(optional)]
    pub role: Option<MeasurementRole>,
    #[ts(optional)]
    pub tag: Option<String>,
}

#[derive(Deserialize, Default, ts_rs::TS)]
pub struct LoadMeasurementOptions {
    #[ts(optional)]
    pub prefix: Option<String>,
    #[serde(rename = "setActive")]
    #[ts(optional)]
    pub set_active_camel: Option<bool>,
    #[ts(optional)]
    pub set_active: Option<bool>,
}

#[derive(Deserialize, Default, ts_rs::TS)]
pub struct SaveCalibrationOptions {
    #[ts(optional)]
    pub stage: Option<bool>,
    #[serde(flatten)]
    pub meta: SaveCalibrationMeta,
}

#[derive(Deserialize, Default, ts_rs::TS)]
pub struct AvrUploadStatusOptions {
    #[serde(rename = "audysseyPort")]
    #[ts(optional)]
    pub audyssey_port_camel: Option<u16>,
    #[ts(optional)]
    pub audyssey_port: Option<u16>,
    #[serde(rename = "diracPort")]
    #[ts(optional)]
    pub dirac_port_camel: Option<u16>,
    #[ts(optional)]
    pub dirac_port: Option<u16>,
    #[serde(rename = "diracRestPort")]
    #[ts(optional)]
    pub dirac_rest_port_camel: Option<u16>,
    #[ts(optional)]
    pub dirac_rest_port: Option<u16>,
}

#[derive(Deserialize)]
struct IdRequest {
    id: String,
}

#[derive(Deserialize)]
struct LoadMeasurementRequest {
    id: String,
    #[serde(default)]
    prefix: String,
    #[serde(default = "default_true")]
    set_active: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Deserialize)]
struct UpdateMeasurementMetaRequest {
    id: String,
    #[serde(flatten)]
    patch: MeasurementMetaPatch,
}

#[derive(Deserialize, Default)]
struct ReviewRequest {
    id: Option<String>,
}

#[derive(Deserialize)]
struct SaveCalibrationRequest {
    payload: Value,
    #[serde(default)]
    stage: bool,
    #[serde(flatten)]
    meta: SaveCalibrationMeta,
}

#[allow(clippy::too_many_arguments)]
async fn handle_measurements(
    apps: &AppManager,
    dsp: &DspRuntime,
    controller: &Controller,
    files: &ScopedFiles,
    measurements: &MeasurementLibrary,
    app_id: &str,
    op: &str,
    payload: Value,
) -> Result<Value, String> {
    require_perm(apps, app_id, AppPermission::Measurements)?;
    match op {
        "current" => dsp.dispatch("measurement.current", json!({})),
        "list" => {
            let filter: ListMeasurementsFilter = serde_json::from_value(payload).unwrap_or_default();
            let lib = measurements.clone();
            let entries = tauri::async_runtime::spawn_blocking(move || {
                let mut list = lib.list();
                if let Some(role) = filter.role {
                    list.retain(|e| e.role == role);
                }
                if let Some(tag) = filter.tag.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    list.retain(|e| e.tags.iter().any(|t| t.eq_ignore_ascii_case(tag)));
                }
                list
            })
            .await
            .map_err(|e| e.to_string())?;
            serde_json::to_value(entries).map_err(|e| e.to_string())
        }
        "get" => {
            let req: IdRequest = serde_json::from_value(payload).map_err(|e| format!("invalid id: {e}"))?;
            let lib = measurements.clone();
            let entry = tauri::async_runtime::spawn_blocking(move || lib.get_entry(&req.id))
                .await
                .map_err(|e| e.to_string())??;
            serde_json::to_value(entry).map_err(|e| e.to_string())
        }
        "load" => {
            let req: LoadMeasurementRequest =
                serde_json::from_value(payload).map_err(|e| format!("invalid load request: {e}"))?;
            let lib = measurements.clone();
            let rt = dsp.clone();
            let meta = tauri::async_runtime::spawn_blocking(move || {
                let (set, entry) = lib.read_set(&req.id)?;
                Ok::<_, String>(rt.load_measurement_set_with_options(
                    &set,
                    entry.label,
                    Some(entry.id),
                    &req.prefix,
                    req.set_active,
                ))
            })
            .await
            .map_err(|e| e.to_string())??;
            serde_json::to_value(meta).map_err(|e| e.to_string())
        }
        "save" => {
            let req: SaveMeasurementRequest =
                serde_json::from_value(payload).map_err(|e| format!("invalid save measurement payload: {e}"))?;
            let lib = measurements.clone();
            let rt = dsp.clone();
            let source_app = apps.get(app_id).map(|a| a.id).unwrap_or_else(|| app_id.to_string());
            let entry = tauri::async_runtime::spawn_blocking(move || {
                lib.save_from_workspace(req, &rt, Some(&source_app))
            })
            .await
            .map_err(|e| e.to_string())??;
            serde_json::to_value(entry).map_err(|e| e.to_string())
        }
        "update_meta" => {
            let req: UpdateMeasurementMetaRequest =
                serde_json::from_value(payload).map_err(|e| format!("invalid update_meta payload: {e}"))?;
            let lib = measurements.clone();
            let entry = tauri::async_runtime::spawn_blocking(move || lib.update_meta(&req.id, req.patch))
                .await
                .map_err(|e| e.to_string())??;
            serde_json::to_value(entry).map_err(|e| e.to_string())
        }
        "delete" => {
            let req: IdRequest = serde_json::from_value(payload).map_err(|e| format!("invalid id: {e}"))?;
            let lib = measurements.clone();
            tauri::async_runtime::spawn_blocking(move || lib.delete(&req.id))
                .await
                .map_err(|e| e.to_string())??;
            serde_json::to_value(DeletedReply { deleted: true }).map_err(|e| e.to_string())
        }
        "review" => {
            let req: ReviewRequest = serde_json::from_value(payload).unwrap_or_default();
            if let Some(id) = req.id.filter(|s| !s.trim().is_empty()) {
                let lib = measurements.clone();
                let review = tauri::async_runtime::spawn_blocking(move || {
                    let (set, entry) = lib.read_set(&id)?;
                    Ok::<_, String>(build_review(&set, entry.label))
                })
                .await
                .map_err(|e| e.to_string())??;
                serde_json::to_value(review).map_err(|e| e.to_string())
            } else {
                let (set, title) = controller.measurement_set().await?;
                let review = tauri::async_runtime::spawn_blocking(move || build_review(&set, title))
                    .await
                    .map_err(|e| e.to_string())?;
                serde_json::to_value(review).map_err(|e| e.to_string())
            }
        }
        "from_session" => {
            let (set, title) = controller.measurement_set().await?;
            let session_id = controller.view().await.session_id;
            let meta = dsp.load_measurement_set_with_options(&set, title, session_id, "", true);
            serde_json::to_value(meta).map_err(|e| e.to_string())
        }
        "load_set" => {
            let req: PathRequest = serde_json::from_value(payload).map_err(|e| format!("invalid path: {e}"))?;
            let dir = PathBuf::from(&req.path);
            if !files.can_read_dir(app_id, &dir) {
                return Err(
                    "access denied: pick the measurement folder via impulse.files.pickDirectory first".into(),
                );
            }
            let rt = dsp.clone();
            tauri::async_runtime::spawn_blocking(move || {
                let set = MeasurementSet::read(&dir).map_err(|e| format!("read measurement set: {e}"))?;
                let title = dir.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                let meta = rt.load_measurement_set(&set, title);
                serde_json::to_value(meta).map_err(|e| e.to_string())
            })
            .await
            .map_err(|e| e.to_string())?
        }
        _ => Err(format!("unknown measurements operation: {op:?}")),
    }
}

async fn handle_calibrations(
    app_handle: &AppHandle,
    apps: &AppManager,
    calibrations: &CalibrationLibrary,
    app_id: &str,
    op: &str,
    payload: Value,
) -> Result<Value, String> {
    require_perm(apps, app_id, AppPermission::Measurements)?;
    match op {
        "list" => {
            let lib = calibrations.clone();
            let list = tauri::async_runtime::spawn_blocking(move || lib.list())
                .await
                .map_err(|e| e.to_string())?;
            serde_json::to_value(list).map_err(|e| e.to_string())
        }
        "get" => {
            let req: IdRequest = serde_json::from_value(payload).map_err(|e| format!("invalid id: {e}"))?;
            let lib = calibrations.clone();
            let (entry, body) = tauri::async_runtime::spawn_blocking(move || lib.read_payload(&req.id))
                .await
                .map_err(|e| e.to_string())??;
            serde_json::to_value(CalibrationGetReply { entry, payload: body }).map_err(|e| e.to_string())
        }
        "save" => {
            let req: SaveCalibrationRequest =
                serde_json::from_value(payload).map_err(|e| format!("invalid calibration save payload: {e}"))?;
            let lib = calibrations.clone();
            let source_app = apps.get(app_id).map(|a| a.name).unwrap_or_else(|| app_id.to_string());
            let stage = req.stage;
            let payload_for_stage = if stage { Some(req.payload.clone()) } else { None };
            let entry = {
                let src = source_app.clone();
                tauri::async_runtime::spawn_blocking(move || lib.save(req.payload, req.meta, Some(&src)))
                    .await
                    .map_err(|e| e.to_string())??
            };
            if let Some(stage_body) = payload_for_stage {
                let staging_dir = apps.root().join("_staged_uploads");
                let preview = tauri::async_runtime::spawn_blocking(move || {
                    stage_upload_package(&staging_dir, stage_body, Some(&source_app))
                })
                .await
                .map_err(|e| e.to_string())??;
                let _ = app_handle.emit(UPLOAD_STAGED_EVENT, &preview);
            }
            serde_json::to_value(entry).map_err(|e| e.to_string())
        }
        "delete" => {
            let req: IdRequest = serde_json::from_value(payload).map_err(|e| format!("invalid id: {e}"))?;
            let lib = calibrations.clone();
            tauri::async_runtime::spawn_blocking(move || lib.delete(&req.id))
                .await
                .map_err(|e| e.to_string())??;
            serde_json::to_value(DeletedReply { deleted: true }).map_err(|e| e.to_string())
        }
        _ => Err(format!("unknown calibrations operation: {op:?}")),
    }
}

async fn handle_session(
    apps: &AppManager,
    controller: &Controller,
    app_id: &str,
    op: &str,
) -> Result<Value, String> {
    require_perm(apps, app_id, AppPermission::Measurements)?;
    match op {
        "status" => {
            let view = controller.view().await;
            serde_json::to_value(view).map_err(|e| e.to_string())
        }
        _ => Err(format!("unknown session operation: {op:?}")),
    }
}

#[derive(Deserialize)]
struct HostRequest {
    host: String,
    port: Option<u16>,
}

#[derive(Deserialize)]
struct SetVolumeRequest {
    host: String,
    db: f64,
}

#[derive(Deserialize)]
struct DiracAddrRequest {
    address: String,
}

#[derive(Deserialize)]
struct AvrUploadStatusRequest {
    host: String,
    audyssey_port: Option<u16>,
    dirac_port: Option<u16>,
    dirac_rest_port: Option<u16>,
}

async fn handle_upload(
    app_handle: &AppHandle,
    apps: &AppManager,
    calibrations: &CalibrationLibrary,
    app_id: &str,
    op: &str,
    payload: Value,
) -> Result<Value, String> {
    require_perm(apps, app_id, AppPermission::Dsp)?;
    match op {
        "stage" => {
            let resolved_payload = if let Some(cal_id) = payload
                .get("calibration_id")
                .and_then(Value::as_str)
                .filter(|_| payload.get("detectedChannels").is_none() && payload.get("format").is_none())
            {
                require_perm(apps, app_id, AppPermission::Measurements)?;
                let lib = calibrations.clone();
                let id = cal_id.to_string();
                let (_entry, body) = tauri::async_runtime::spawn_blocking(move || lib.read_payload(&id))
                    .await
                    .map_err(|e| e.to_string())??;
                body
            } else {
                payload
            };
            let staging_dir = apps.root().join("_staged_uploads");
            let hint = apps.get(app_id).map(|a| a.name).unwrap_or_else(|| app_id.to_string());
            let preview = tauri::async_runtime::spawn_blocking(move || {
                stage_upload_package(&staging_dir, resolved_payload, Some(&hint))
            })
            .await
            .map_err(|e| e.to_string())??;
            let _ = app_handle.emit(UPLOAD_STAGED_EVENT, &preview);
            serde_json::to_value(StageUploadReply {
                staged: true,
                path: preview.path,
                target: preview.target,
                title: preview.title,
                channels: preview.channels.len(),
            })
            .map_err(|e| e.to_string())
        }
        _ => Err(format!("unknown upload operation: {op:?}")),
    }
}

async fn handle_hardware(apps: &AppManager, app_id: &str, op: &str, payload: Value) -> Result<Value, String> {
    match op {
        "discover" => {
            require_perm(apps, app_id, AppPermission::AvrRead)?;
            let host = payload.get("host").and_then(|v| v.as_str()).map(str::to_string);
            let found = discover_impl(host).await?;
            serde_json::to_value(found).map_err(|e| e.to_string())
        }
        "avr_upload_status" => {
            require_perm(apps, app_id, AppPermission::AvrRead)?;
            let req: AvrUploadStatusRequest =
                serde_json::from_value(payload).map_err(|e| format!("invalid host: {e}"))?;
            let ip: std::net::IpAddr = req
                .host
                .trim()
                .parse()
                .map_err(|_| format!("{:?} is not an IP address", req.host))?;
            let status = inspect_avr_upload_status(
                ip,
                req.audyssey_port,
                req.dirac_port,
                req.dirac_rest_port,
            )
            .await;
            serde_json::to_value(status).map_err(|e| e.to_string())
        }
        "denon.volume" => {
            require_perm(apps, app_id, AppPermission::AvrRead)?;
            let req: HostRequest = serde_json::from_value(payload).map_err(|e| format!("invalid host: {e}"))?;
            let mv = Denon::new(&req.host).master_volume().await.map_err(|e| e.to_string())?;
            let db = db_from_mv(&mv).ok_or_else(|| format!("unexpected MV value {mv:?}"))?;
            serde_json::to_value(DenonVolumeReply { mv, db }).map_err(|e| e.to_string())
        }
        "denon.set_volume" => {
            require_perm(apps, app_id, AppPermission::AvrWrite)?;
            let req: SetVolumeRequest = serde_json::from_value(payload).map_err(|e| format!("invalid payload: {e}"))?;
            let mv = mv_from_db(req.db).ok_or_else(|| format!("volume {} dB out of range", req.db))?;
            Denon::new(&req.host).set_master_volume_verified(&mv).await.map_err(|e| e.to_string())?;
            serde_json::to_value(DenonVolumeReply { mv, db: req.db }).map_err(|e| e.to_string())
        }
        "audyssey.avr_info" => {
            require_perm(apps, app_id, AppPermission::AvrRead)?;
            let req: HostRequest = serde_json::from_value(payload).map_err(|e| format!("invalid host: {e}"))?;
            let mut client = AudysseyClient::connect(&req.host, req.port.unwrap_or(AUDYSSEY_DEFAULT_PORT))
                .await
                .map_err(|e| e.to_string())?;
            client.get_avr_info().await.map_err(|e| e.to_string())
        }
        "audyssey.avr_status" => {
            require_perm(apps, app_id, AppPermission::AvrRead)?;
            let req: HostRequest = serde_json::from_value(payload).map_err(|e| format!("invalid host: {e}"))?;
            let mut client = AudysseyClient::connect(&req.host, req.port.unwrap_or(AUDYSSEY_DEFAULT_PORT))
                .await
                .map_err(|e| e.to_string())?;
            client.get_avr_status().await.map_err(|e| e.to_string())
        }
        "dirac.device_info" => {
            require_perm(apps, app_id, AppPermission::AvrRead)?;
            let req: DiracAddrRequest = serde_json::from_value(payload).map_err(|e| format!("invalid address: {e}"))?;
            let mut client = DiracClient::connect(&req.address).await.map_err(|e| e.to_string())?;
            let info = client
                .get_device_info(avrcal_dirac::proto::Void {})
                .await
                .map_err(|e| e.to_string())?;
            serde_json::to_value(DebugReply { debug: format!("{info:?}") }).map_err(|e| e.to_string())
        }
        "dirac.operation_mode" => {
            require_perm(apps, app_id, AppPermission::AvrRead)?;
            let req: DiracAddrRequest = serde_json::from_value(payload).map_err(|e| format!("invalid address: {e}"))?;
            let mut client = DiracClient::connect(&req.address).await.map_err(|e| e.to_string())?;
            let mode = client
                .get_operation_mode(avrcal_dirac::proto::Void {})
                .await
                .map_err(|e| e.to_string())?;
            serde_json::to_value(DebugReply { debug: format!("{mode:?}") }).map_err(|e| e.to_string())
        }
        _ => Err(format!("unknown hardware operation: {op:?}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scoped_files_blocks_unpicked_paths_and_allows_picked_paths() {
        let tmp = tempfile::tempdir().unwrap();
        let allowed = tmp.path().join("ok.txt");
        let secret = tmp.path().join("secret.txt");
        std::fs::write(&allowed, "hello").unwrap();
        std::fs::write(&secret, "nope").unwrap();

        let files = ScopedFiles::new();
        assert!(read_scoped_text(&files, "app1", &secret).is_err());

        files.allow_read("app1", allowed.clone());
        let val = read_scoped_text(&files, "app1", &allowed).unwrap();
        assert_eq!(val["content"], "hello");
        // Another app still cannot read it:
        assert!(read_scoped_text(&files, "app2", &allowed).is_err());

        // Binary base64 write & read strictly scoped.
        let bin_path = tmp.path().join("out.bin");
        assert!(write_scoped_bytes(&files, "app1", &bin_path, "AQID").is_err());
        files.allow_write("app1", bin_path.clone());
        files.allow_read("app1", bin_path.clone());
        write_scoped_bytes(&files, "app1", &bin_path, "AQID").unwrap();
        let read_bin = read_scoped_bytes(&files, "app1", &bin_path).unwrap();
        assert_eq!(read_bin["base64"], "AQID");
        assert_eq!(read_bin["bytes"], 3);
    }

    #[test]
    fn permission_check_rejects_ungranted_hardware_access() {
        let tmp = tempfile::tempdir().unwrap();
        let apps = AppManager::new(tmp.path().join("apps"));
        let html = tmp.path().join("demo.html");
        std::fs::write(&html, "<html></html>").unwrap();
        let app = apps.install_from_path(&html, None).unwrap();

        assert!(require_perm(&apps, &app.id, AppPermission::Dsp).is_ok());
        assert!(require_perm(&apps, &app.id, AppPermission::AvrRead).is_err());
        assert!(require_perm(&apps, &app.id, AppPermission::AvrWrite).is_err());
    }
}
