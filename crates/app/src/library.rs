//! Managed local libraries for measurements (`sessions/`) and calibrations
//! (`calibrations/`) stored next to the app (or app-data fallback).
//!
//! Both the Impulse UI and capability-gated apps (with the `measurements`
//! permission) read and write through these managers so captures are always
//! recoverable on disk and carry first-class provenance metadata (`role`,
//! `eq_state`, `validates`, `tags`, `notes`).

use crate::dsp_api::DspRuntime;
use crate::upload::inspect_upload_file;
use avrcal_measurement::manifest::{
    EqState, Manifest, MeasurementRole, Mic, Receiver, Scale, utc_now_rfc3339,
};
use avrcal_measurement::{MeasurementSet, Response};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_CALIBRATION_BYTES: usize = 64 * 1024 * 1024;
const CALIBRATION_PAYLOAD_FILE: &str = "calibration.json";
const CALIBRATION_META_FILE: &str = "meta.json";

fn now_unix() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn dir_modified_unix(path: &Path) -> u64 {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn is_valid_library_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && !id.starts_with('.')
        && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn slugify(raw: &str, fallback: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
        if out.len() >= 48 {
            break;
        }
    }
    let trimmed = out.trim_matches('-');
    if trimmed.is_empty() { fallback.to_string() } else { trimmed.to_string() }
}

fn unique_id(root: &Path, preferred: Option<&str>, label_hint: Option<&str>, fallback: &str) -> Result<String, String> {
    if let Some(raw) = preferred.map(str::trim).filter(|s| !s.is_empty()) {
        if !is_valid_library_id(raw) {
            return Err(format!(
                "invalid library id {:?}: use letters, digits, '-' or '_'",
                raw
            ));
        }
        return Ok(raw.to_string());
    }
    let base = slugify(label_hint.unwrap_or(""), fallback);
    let stamp = now_unix();
    let candidate = format!("{base}-{stamp}");
    if !root.join(&candidate).exists() {
        return Ok(candidate);
    }
    for n in 2..1000 {
        let next = format!("{candidate}-{n}");
        if !root.join(&next).exists() {
            return Ok(next);
        }
    }
    Err("could not allocate unique library id".into())
}

fn copy_dir_recursive(from: &Path, to: &Path) -> Result<(), String> {
    std::fs::create_dir_all(to).map_err(|e| format!("create {}: {e}", to.display()))?;
    for entry in std::fs::read_dir(from).map_err(|e| format!("read {}: {e}", from.display()))? {
        let entry = entry.map_err(|e| e.to_string())?;
        let target = to.join(entry.file_name());
        let ftype = entry.file_type().map_err(|e| e.to_string())?;
        if ftype.is_dir() {
            copy_dir_recursive(&entry.path(), &target)?;
        } else if ftype.is_file() {
            std::fs::copy(entry.path(), &target)
                .map_err(|e| format!("copy {} -> {}: {e}", entry.path().display(), target.display()))?;
        }
    }
    Ok(())
}

// =============================================================================
// Measurement Library (`sessions/`)
// =============================================================================

#[derive(Debug, Clone, Serialize, Deserialize, ts_rs::TS)]
pub struct LibraryMeasurementEntry {
    pub id: String,
    pub dir: String,
    pub label: String,
    pub created: String,
    #[ts(type = "number")]
    pub modified_unix: u64,
    pub role: MeasurementRole,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eq_state: Option<EqState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub validates: Option<String>,
    pub receiver: Receiver,
    pub mic: Mic,
    pub sample_rate: u32,
    pub channels: Vec<String>,
    pub positions: Vec<u32>,
    pub response_count: usize,
    pub has_raw_captures: bool,
    #[serde(default)]
    pub extra: Value,
}

#[derive(Debug, Clone, Default, Deserialize, ts_rs::TS)]
pub struct MeasurementMetaPatch {
    #[ts(optional)]
    pub label: Option<String>,
    #[ts(optional)]
    pub role: Option<MeasurementRole>,
    #[ts(optional)]
    pub notes: Option<Option<String>>,
    #[ts(optional)]
    pub tags: Option<Vec<String>>,
    #[ts(optional)]
    pub eq_state: Option<Option<EqState>>,
    #[ts(optional)]
    pub validates: Option<Option<String>>,
    #[ts(optional)]
    pub extra: Option<Value>,
}

#[derive(Debug, Clone, Deserialize, ts_rs::TS)]
pub struct SaveMeasurementResponseInput {
    #[serde(default)]
    #[ts(as = "Option<u32>", optional)]
    pub position: u32,
    pub channel: String,
    #[serde(default)]
    #[ts(as = "Option<usize>", optional)]
    pub reference_index: usize,
    /// Load samples from an existing `DspRuntime` workspace IR ID.
    #[ts(optional)]
    pub ir_id: Option<String>,
    /// Or provide inline samples directly.
    #[ts(optional)]
    pub samples: Option<Vec<f64>>,
}

#[derive(Debug, Clone, Deserialize, ts_rs::TS)]
pub struct SaveMeasurementRequest {
    #[ts(optional)]
    pub id: Option<String>,
    #[ts(optional)]
    pub label: Option<String>,
    #[serde(default)]
    #[ts(optional)]
    pub role: Option<MeasurementRole>,
    #[ts(optional)]
    pub notes: Option<String>,
    #[serde(default)]
    #[ts(as = "Option<Vec<String>>", optional)]
    pub tags: Vec<String>,
    #[ts(optional)]
    pub eq_state: Option<EqState>,
    #[ts(optional)]
    pub validates: Option<String>,
    #[ts(optional)]
    pub receiver: Option<Receiver>,
    #[ts(optional)]
    pub mic: Option<Mic>,
    #[ts(optional)]
    pub sample_rate: Option<u32>,
    #[ts(optional)]
    pub scale: Option<Scale>,
    #[ts(optional)]
    pub master_volume: Option<String>,
    #[serde(default)]
    #[ts(as = "Option<BTreeMap<String, BTreeMap<String, String>>>", optional)]
    pub speaker_settings: BTreeMap<String, BTreeMap<String, String>>,
    #[serde(default)]
    #[ts(as = "Option<Value>", optional)]
    pub extra: Value,
    #[serde(default)]
    #[ts(as = "Option<bool>", optional)]
    pub overwrite: bool,
    pub responses: Vec<SaveMeasurementResponseInput>,
}

/// Manages recoverable measurement sets stored under `sessions_root`.
#[derive(Debug, Clone)]
pub struct MeasurementLibrary {
    root: PathBuf,
}

impl MeasurementLibrary {
    pub fn new(root: PathBuf) -> Self {
        let _ = std::fs::create_dir_all(&root);
        Self { root }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn entry_dir(&self, id: &str) -> Result<PathBuf, String> {
        if !is_valid_library_id(id) {
            return Err(format!("invalid measurement id: {id:?}"));
        }
        Ok(self.root.join(id))
    }

    fn entry_from_dir(id: &str, dir: &Path) -> Option<LibraryMeasurementEntry> {
        let manifest_path = dir.join("manifest.json");
        let text = std::fs::read_to_string(&manifest_path).ok()?;
        let mut manifest: Manifest = serde_json::from_str(&text).ok()?;
        manifest.infer_metadata_from_extra();

        let mut channels = Vec::new();
        let mut positions = Vec::new();
        for r in &manifest.responses {
            if !channels.contains(&r.channel) {
                channels.push(r.channel.clone());
            }
            if !positions.contains(&r.position) {
                positions.push(r.position);
            }
        }
        positions.sort_unstable();

        let label = manifest
            .label
            .clone()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| manifest.receiver.model.clone().filter(|s| !s.trim().is_empty()))
            .unwrap_or_else(|| id.to_string());

        let has_raw_captures = dir.join("pos0").is_dir() || dir.join("captures").is_dir();
        let modified_unix = dir_modified_unix(&manifest_path).max(dir_modified_unix(dir));

        Some(LibraryMeasurementEntry {
            id: id.to_string(),
            dir: dir.to_string_lossy().into_owned(),
            label,
            created: manifest.created,
            modified_unix,
            role: manifest.role,
            notes: manifest.notes,
            tags: manifest.tags,
            eq_state: manifest.eq_state,
            validates: manifest.validates,
            receiver: manifest.receiver,
            mic: manifest.mic,
            sample_rate: manifest.sample_rate,
            channels,
            positions,
            response_count: manifest.responses.len(),
            has_raw_captures,
            extra: manifest.extra,
        })
    }

    /// List all saved measurement sets in `sessions_root`, newest first.
    pub fn list(&self) -> Vec<LibraryMeasurementEntry> {
        let Ok(rd) = std::fs::read_dir(&self.root) else {
            return Vec::new();
        };
        let mut entries = Vec::new();
        for item in rd.flatten() {
            let path = item.path();
            if !path.is_dir() {
                continue;
            }
            let Some(name) = item.file_name().to_str().map(str::to_string) else {
                continue;
            };
            if !is_valid_library_id(&name) {
                continue;
            }
            if let Some(entry) = Self::entry_from_dir(&name, &path) {
                entries.push(entry);
            }
        }
        entries.sort_by(|a, b| {
            b.modified_unix
                .cmp(&a.modified_unix)
                .then_with(|| b.created.cmp(&a.created))
                .then_with(|| b.id.cmp(&a.id))
        });
        entries
    }

    pub fn get_entry(&self, id: &str) -> Result<LibraryMeasurementEntry, String> {
        let dir = self.entry_dir(id)?;
        Self::entry_from_dir(id, &dir).ok_or_else(|| format!("measurement {id:?} not found"))
    }

    pub fn read_set(&self, id: &str) -> Result<(MeasurementSet, LibraryMeasurementEntry), String> {
        let dir = self.entry_dir(id)?;
        let mut set = MeasurementSet::read(&dir).map_err(|e| format!("read measurement {id:?}: {e}"))?;
        set.manifest.infer_metadata_from_extra();
        let entry = Self::entry_from_dir(id, &dir).ok_or_else(|| format!("measurement {id:?} not found"))?;
        Ok((set, entry))
    }

    /// Update metadata fields on `manifest.json` in place without rewriting WAVs.
    pub fn update_meta(&self, id: &str, patch: MeasurementMetaPatch) -> Result<LibraryMeasurementEntry, String> {
        let dir = self.entry_dir(id)?;
        let manifest_path = dir.join("manifest.json");
        let text = std::fs::read_to_string(&manifest_path)
            .map_err(|e| format!("measurement {id:?} not found: {e}"))?;
        let mut manifest: Manifest = serde_json::from_str(&text)
            .map_err(|e| format!("parse manifest.json for {id:?}: {e}"))?;

        if let Some(label) = patch.label {
            let trimmed = label.trim().to_string();
            manifest.label = if trimmed.is_empty() { None } else { Some(trimmed) };
        }
        if let Some(role) = patch.role {
            manifest.role = role;
        }
        if let Some(notes) = patch.notes {
            manifest.notes = notes.and_then(|s| {
                let t = s.trim().to_string();
                if t.is_empty() { None } else { Some(t) }
            });
        }
        if let Some(tags) = patch.tags {
            let mut clean: Vec<String> = tags
                .into_iter()
                .map(|t| t.trim().to_string())
                .filter(|t| !t.is_empty())
                .collect();
            clean.sort();
            clean.dedup();
            manifest.tags = clean;
        }
        if let Some(eq_state) = patch.eq_state {
            manifest.eq_state = eq_state;
        }
        if let Some(validates) = patch.validates {
            manifest.validates = validates.and_then(|s| {
                let t = s.trim().to_string();
                if t.is_empty() { None } else { Some(t) }
            });
        }
        if let Some(extra) = patch.extra {
            manifest.extra = extra;
        }
        manifest.ensure_created_now();

        let tmp = dir.join(".manifest.json.tmp");
        let serialized = serde_json::to_string_pretty(&manifest).map_err(|e| e.to_string())? + "\n";
        std::fs::write(&tmp, serialized).map_err(|e| format!("write manifest tmp: {e}"))?;
        std::fs::rename(&tmp, &manifest_path).map_err(|e| format!("replace manifest.json: {e}"))?;

        self.get_entry(id)
    }

    /// Create or overwrite a measurement set directly in the library from workspace IRs or inline samples.
    pub fn save_from_workspace(
        &self,
        req: SaveMeasurementRequest,
        dsp: &DspRuntime,
        source_app: Option<&str>,
    ) -> Result<LibraryMeasurementEntry, String> {
        if req.responses.is_empty() {
            return Err("measurement set must include at least one response".into());
        }
        std::fs::create_dir_all(&self.root).map_err(|e| e.to_string())?;
        let id = unique_id(&self.root, req.id.as_deref(), req.label.as_deref(), "measurement")?;
        let dir = self.entry_dir(&id)?;
        if dir.exists() && !req.overwrite {
            return Err(format!("measurement {id:?} already exists; pass overwrite: true to replace it"));
        }

        let mut inferred_rate: Option<u32> = req.sample_rate;
        let mut responses = Vec::with_capacity(req.responses.len());
        for item in &req.responses {
            let (samples_f64, rate_opt) = if let Some(ir_id) = item.ir_id.as_deref() {
                let stored = dsp
                    .get_stored_ir(ir_id)
                    .ok_or_else(|| format!("workspace IR not found: {ir_id:?}"))?;
                (stored.samples, Some(stored.sample_rate.round() as u32))
            } else if let Some(raw) = item.samples.as_ref() {
                (raw.clone(), None)
            } else {
                return Err(format!(
                    "response P{} {} needs either ir_id or samples",
                    item.position, item.channel
                ));
            };
            if inferred_rate.is_none() {
                inferred_rate = rate_opt;
            }
            if samples_f64.is_empty() {
                return Err(format!("response P{} {} has 0 samples", item.position, item.channel));
            }
            let samples: Vec<f32> = samples_f64.into_iter().map(|v| v as f32).collect();
            responses.push(Response {
                position: item.position,
                channel: item.channel.clone(),
                reference_index: item.reference_index,
                samples,
            });
        }

        let sample_rate = inferred_rate.unwrap_or(48_000);
        let receiver = req.receiver.unwrap_or(Receiver { model: None, host: None, firmware: None });
        let mic = req.mic.unwrap_or(Mic::Umik {
            serial: None,
            sens_factor_db: None,
            cal_file: None,
            cal_file_sha256: None,
            correction_applied: false,
        });
        let scale = req.scale.unwrap_or(Scale {
            factor: 1.0,
            basis: "saved from Impulse workspace".into(),
        });
        let mut manifest = Manifest::new(receiver, mic, sample_rate, scale);
        manifest.created = utc_now_rfc3339();
        manifest.role = req.role.unwrap_or(MeasurementRole::Custom);
        manifest.label = req.label.and_then(|s| {
            let t = s.trim().to_string();
            if t.is_empty() { None } else { Some(t) }
        });
        manifest.notes = req.notes.and_then(|s| {
            let t = s.trim().to_string();
            if t.is_empty() { None } else { Some(t) }
        });
        manifest.tags = req
            .tags
            .into_iter()
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
            .collect();
        manifest.tags.sort();
        manifest.tags.dedup();
        manifest.eq_state = req.eq_state.or_else(|| {
            source_app.map(|app| EqState {
                active_eq: None,
                slot_or_preset: None,
                bass_management: None,
                source: Some(format!("app:{app}")),
            })
        });
        manifest.validates = req.validates.and_then(|s| {
            let t = s.trim().to_string();
            if t.is_empty() { None } else { Some(t) }
        });
        manifest.master_volume = req.master_volume;
        manifest.speaker_settings = req.speaker_settings;
        manifest.extra = req.extra;

        let set = MeasurementSet { manifest, responses };
        set.write(&dir).map_err(|e| format!("write measurement set: {e}"))?;
        self.get_entry(&id)
    }

    /// Import an existing `MeasurementSet` directory from disk into `sessions_root`.
    pub fn import_dir(
        &self,
        src_dir: &Path,
        label: Option<&str>,
        role: Option<MeasurementRole>,
    ) -> Result<LibraryMeasurementEntry, String> {
        let mut set = MeasurementSet::read(src_dir)
            .map_err(|e| format!("not a valid measurement set ({}): {e}", src_dir.display()))?;
        std::fs::create_dir_all(&self.root).map_err(|e| e.to_string())?;
        let folder_hint = src_dir.file_name().and_then(|n| n.to_str());
        let id = unique_id(&self.root, None, label.or(folder_hint), "imported")?;
        let dst = self.entry_dir(&id)?;

        // Copy raw captures / extra files if present, then write normalized manifest + IRs.
        copy_dir_recursive(src_dir, &dst)?;
        set.manifest.ensure_created_now();
        set.manifest.infer_metadata_from_extra();
        if let Some(l) = label.map(str::trim).filter(|s| !s.is_empty()) {
            set.manifest.label = Some(l.to_string());
        } else if set.manifest.label.is_none() {
            set.manifest.label = folder_hint.map(str::to_string);
        }
        if let Some(r) = role {
            set.manifest.role = r;
        }
        set.write(&dst).map_err(|e| format!("write imported measurement set: {e}"))?;
        self.get_entry(&id)
    }

    pub fn delete(&self, id: &str) -> Result<(), String> {
        let dir = self.entry_dir(id)?;
        if !dir.exists() {
            return Err(format!("measurement {id:?} not found"));
        }
        std::fs::remove_dir_all(&dir).map_err(|e| format!("remove measurement {id:?}: {e}"))
    }
}

// =============================================================================
// Calibration Library (`calibrations/`)
// =============================================================================

#[derive(Debug, Clone, Serialize, Deserialize, ts_rs::TS)]
pub struct LibraryCalibrationEntry {
    pub id: String,
    pub path: String,
    pub title: String,
    pub target: String,
    pub channels: Vec<String>,
    pub created: String,
    #[ts(type = "number")]
    pub created_at_unix: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_app: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measurement_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot_or_preset: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
}

#[derive(Debug, Clone, Default, Deserialize, ts_rs::TS)]
pub struct SaveCalibrationMeta {
    #[ts(optional)]
    pub id: Option<String>,
    #[ts(optional)]
    pub title: Option<String>,
    #[ts(optional)]
    pub measurement_id: Option<String>,
    #[ts(optional)]
    pub slot_or_preset: Option<String>,
    #[ts(optional)]
    pub notes: Option<String>,
    #[serde(default)]
    #[ts(as = "Option<Vec<String>>", optional)]
    pub tags: Vec<String>,
    #[serde(default)]
    #[ts(as = "Option<bool>", optional)]
    pub overwrite: bool,
}

/// Manages saved calibration files (`.impcal.json` or `.ady`) under `calibrations_root`.
#[derive(Debug, Clone)]
pub struct CalibrationLibrary {
    root: PathBuf,
}

impl CalibrationLibrary {
    pub fn new(root: PathBuf) -> Self {
        let _ = std::fs::create_dir_all(&root);
        Self { root }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn entry_dir(&self, id: &str) -> Result<PathBuf, String> {
        if !is_valid_library_id(id) {
            return Err(format!("invalid calibration id: {id:?}"));
        }
        Ok(self.root.join(id))
    }

    pub fn list(&self) -> Vec<LibraryCalibrationEntry> {
        let Ok(rd) = std::fs::read_dir(&self.root) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for item in rd.flatten() {
            let path = item.path();
            if !path.is_dir() {
                continue;
            }
            let meta_path = path.join(CALIBRATION_META_FILE);
            let Ok(text) = std::fs::read_to_string(&meta_path) else {
                continue;
            };
            if let Ok(entry) = serde_json::from_str::<LibraryCalibrationEntry>(&text) {
                out.push(entry);
            }
        }
        out.sort_by(|a, b| {
            b.created_at_unix
                .cmp(&a.created_at_unix)
                .then_with(|| b.id.cmp(&a.id))
        });
        out
    }

    pub fn get_entry(&self, id: &str) -> Result<LibraryCalibrationEntry, String> {
        let dir = self.entry_dir(id)?;
        let text = std::fs::read_to_string(dir.join(CALIBRATION_META_FILE))
            .map_err(|e| format!("calibration {id:?} not found: {e}"))?;
        serde_json::from_str(&text).map_err(|e| format!("corrupt calibration meta for {id:?}: {e}"))
    }

    pub fn read_payload(&self, id: &str) -> Result<(LibraryCalibrationEntry, Value), String> {
        let entry = self.get_entry(id)?;
        let dir = self.entry_dir(id)?;
        let text = std::fs::read_to_string(dir.join(CALIBRATION_PAYLOAD_FILE))
            .map_err(|e| format!("read calibration payload {id:?}: {e}"))?;
        let payload: Value = serde_json::from_str(&text)
            .map_err(|e| format!("parse calibration payload {id:?}: {e}"))?;
        Ok((entry, payload))
    }

    pub fn save(
        &self,
        payload: Value,
        meta: SaveCalibrationMeta,
        source_app: Option<&str>,
    ) -> Result<LibraryCalibrationEntry, String> {
        if !payload.is_object() {
            return Err("calibration payload must be a JSON object (.impcal.json or .ady)".into());
        }
        let serialized = serde_json::to_string_pretty(&payload).map_err(|e| e.to_string())?;
        if serialized.len() > MAX_CALIBRATION_BYTES {
            return Err(format!(
                "calibration exceeds {} MiB limit",
                MAX_CALIBRATION_BYTES / (1024 * 1024)
            ));
        }

        std::fs::create_dir_all(&self.root).map_err(|e| e.to_string())?;
        let title_hint = meta
            .title
            .as_deref()
            .or_else(|| payload.get("title").and_then(Value::as_str))
            .or_else(|| payload.get("name").and_then(Value::as_str));
        let id = unique_id(&self.root, meta.id.as_deref(), title_hint, "calibration")?;
        let dir = self.entry_dir(&id)?;
        if dir.exists() && !meta.overwrite {
            return Err(format!("calibration {id:?} already exists; pass overwrite: true to replace it"));
        }

        // Write to a temporary path and validate via Impulse's upload parser.
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let payload_path = dir.join(CALIBRATION_PAYLOAD_FILE);
        std::fs::write(&payload_path, serialized.as_bytes())
            .map_err(|e| format!("write calibration payload: {e}"))?;
        let preview = match inspect_upload_file(&payload_path) {
            Ok(p) => p,
            Err(e) => {
                let _ = std::fs::remove_dir_all(&dir);
                return Err(format!("invalid calibration payload: {e}"));
            }
        };

        let title = meta
            .title
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| preview.title.clone());
        let mut tags: Vec<String> = meta
            .tags
            .into_iter()
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
            .collect();
        tags.sort();
        tags.dedup();

        let entry = LibraryCalibrationEntry {
            id: id.clone(),
            path: payload_path.to_string_lossy().into_owned(),
            title,
            target: preview.target,
            channels: preview.channels.into_iter().map(|c| c.channel).collect(),
            created: utc_now_rfc3339(),
            created_at_unix: now_unix(),
            source_app: source_app.map(str::to_string),
            measurement_id: meta.measurement_id.filter(|s| !s.trim().is_empty()),
            slot_or_preset: meta.slot_or_preset.filter(|s| !s.trim().is_empty()),
            notes: meta.notes.filter(|s| !s.trim().is_empty()),
            tags,
        };

        let meta_text = serde_json::to_string_pretty(&entry).map_err(|e| e.to_string())? + "\n";
        std::fs::write(dir.join(CALIBRATION_META_FILE), meta_text)
            .map_err(|e| format!("write calibration meta: {e}"))?;
        Ok(entry)
    }

    pub fn delete(&self, id: &str) -> Result<(), String> {
        let dir = self.entry_dir(id)?;
        if !dir.exists() {
            return Err(format!("calibration {id:?} not found"));
        }
        std::fs::remove_dir_all(&dir).map_err(|e| format!("remove calibration {id:?}: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn measurement_library_saves_lists_updates_and_reloads_from_workspace() {
        let tmp = tempfile::tempdir().unwrap();
        let lib = MeasurementLibrary::new(tmp.path().join("sessions"));
        let dsp = DspRuntime::new();

        let mut fl = vec![0.0; 256];
        fl[32] = 1.0;
        dsp.dispatch("workspace.put_ir", json!({ "id": "src-fl", "sample_rate": 48000.0, "samples": fl }))
            .unwrap();

        let saved = lib
            .save_from_workspace(
                SaveMeasurementRequest {
                    id: Some("room-raw-1".into()),
                    label: Some("Living Room Pre-EQ".into()),
                    role: Some(MeasurementRole::Raw),
                    notes: Some("UMIK-1 90deg".into()),
                    tags: vec!["5.1".into(), "umik".into()],
                    eq_state: Some(EqState {
                        active_eq: Some("off".into()),
                        slot_or_preset: None,
                        bass_management: Some("bypassed".into()),
                        source: Some("dirac_usb".into()),
                    }),
                    validates: None,
                    receiver: Some(Receiver {
                        model: Some("AVR-X3800H".into()),
                        host: Some("192.168.1.87".into()),
                        firmware: None,
                    }),
                    mic: None,
                    sample_rate: Some(48000),
                    scale: None,
                    master_volume: Some("515".into()),
                    speaker_settings: BTreeMap::new(),
                    extra: Value::Null,
                    overwrite: false,
                    responses: vec![
                        SaveMeasurementResponseInput {
                            position: 0,
                            channel: "FL".into(),
                            reference_index: 32,
                            ir_id: Some("src-fl".into()),
                            samples: None,
                        },
                        SaveMeasurementResponseInput {
                            position: 0,
                            channel: "SW1".into(),
                            reference_index: 32,
                            ir_id: None,
                            samples: Some(vec![0.0; 256]),
                        },
                    ],
                },
                &dsp,
                Some("pace-test"),
            )
            .unwrap();

        assert_eq!(saved.id, "room-raw-1");
        assert_eq!(saved.role, MeasurementRole::Raw);
        assert_eq!(saved.channels, vec!["FL", "SW1"]);
        assert!(!saved.created.is_empty());

        // List returns it
        let list = lib.list();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, "room-raw-1");

        // Update metadata to validation
        let updated = lib
            .update_meta(
                "room-raw-1",
                MeasurementMetaPatch {
                    role: Some(MeasurementRole::Validation),
                    validates: Some(Some("slot-2-cal".into())),
                    tags: Some(vec!["slot-2".into(), "5.1".into()]),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(updated.role, MeasurementRole::Validation);
        assert_eq!(updated.validates.as_deref(), Some("slot-2-cal"));
        assert_eq!(updated.tags, vec!["5.1", "slot-2"]);

        // Read back full MeasurementSet
        let (set, _) = lib.read_set("room-raw-1").unwrap();
        assert_eq!(set.manifest.role, MeasurementRole::Validation);
        assert_eq!(set.responses.len(), 2);
        assert_eq!(set.get(0, "FL").unwrap().samples[32], 1.0);

        // Path traversal rejected
        assert!(lib.get_entry("../evil").is_err());

        // Delete
        lib.delete("room-raw-1").unwrap();
        assert!(lib.list().is_empty());
    }

    #[test]
    fn calibration_library_validates_saves_lists_reads_and_deletes() {
        let tmp = tempfile::tempdir().unwrap();
        let lib = CalibrationLibrary::new(tmp.path().join("calibrations"));

        let payload = json!({
            "format": "impulse-calibration",
            "version": 1,
            "target": "dirac",
            "name": "Living Room Slot 2",
            "slot": 2,
            "channels": ["FL", "SW1"],
            "cells": [
                { "input": 0, "output": 0, "fir_48k": [1.0, 0.0, 0.0, 0.0] },
                { "input": 1, "output": 1, "fir_48k": [0.5, 0.0, 0.0, 0.0] }
            ]
        });

        let saved = lib
            .save(
                payload.clone(),
                SaveCalibrationMeta {
                    id: Some("slot2-test".into()),
                    measurement_id: Some("room-raw-1".into()),
                    slot_or_preset: Some("Slot 2".into()),
                    notes: Some("PACE run".into()),
                    tags: vec!["dirac".into(), "5.1".into()],
                    ..Default::default()
                },
                Some("pace"),
            )
            .unwrap();

        assert_eq!(saved.id, "slot2-test");
        assert_eq!(saved.target, "dirac");
        assert_eq!(saved.channels, vec!["FL", "SW1"]);
        assert_eq!(saved.measurement_id.as_deref(), Some("room-raw-1"));

        assert_eq!(lib.list().len(), 1);
        let (entry, read_back) = lib.read_payload("slot2-test").unwrap();
        assert_eq!(entry.title, "Living Room Slot 2");
        assert_eq!(read_back["target"], "dirac");

        lib.delete("slot2-test").unwrap();
        assert!(lib.list().is_empty());
    }
}
