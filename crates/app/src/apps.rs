//! Local, multi-forge (GitHub / GitLab / Forgejo / Gitea / Codeberg), and
//! URL-downloaded HTML app / web bundle manager for Impulse, with Rust-enforced
//! per-app capability permissions, SemVer update checking, and isolated storage.

use crate::forge::{
    AppSource, AppUpdateInfo, ForgeKind, check_min_impulse_version, http_client, is_newer_version,
    parse_install_target, resolve_source, resolve_target, strip_v_prefix,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::Cursor;
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use zip::ZipArchive;

/// Maximum download or archive size accepted (50 MiB).
pub const MAX_BUNDLE_BYTES: usize = 50 * 1024 * 1024;
/// Maximum total extracted size for a zip bundle (100 MiB).
const MAX_EXTRACTED_BYTES: u64 = 100 * 1024 * 1024;
/// Metadata filename stored inside each installed app directory.
const META_FILE: &str = ".impulse-meta.json";
const LEGACY_META_FILE: &str = ".avrcal-meta.json";
const STORAGE_FILE: &str = ".storage.json";
const MAX_STORAGE_BYTES: usize = 2 * 1024 * 1024;

/// Capability permissions that an installed app can request and be granted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ts_rs::TS)]
pub enum AppPermission {
    /// Pure in-memory acoustic DSP math & IR workspace (always granted).
    #[serde(rename = "dsp")]
    Dsp,
    /// Read & write Impulse's measurement and calibration libraries.
    #[serde(rename = "measurements")]
    Measurements,
    /// Open native file/folder pickers and read/write explicitly user-chosen files.
    #[serde(rename = "files")]
    Files,
    /// Discover AVRs and read receiver info/status/volume (Audyssey, Dirac, Denon).
    #[serde(rename = "avr:read")]
    AvrRead,
    /// Modify receiver settings (volume, Audyssey/Dirac filter upload & activation).
    #[serde(rename = "avr:write")]
    AvrWrite,
}

impl AppPermission {
    pub const ALL: [AppPermission; 5] = [
        AppPermission::Dsp,
        AppPermission::Measurements,
        AppPermission::Files,
        AppPermission::AvrRead,
        AppPermission::AvrWrite,
    ];
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "kebab-case")]
pub enum AppKind {
    SingleHtml,
    ZipBundle,
    LocalDir,
    LinkedDir,
}

/// Optional manifest (`impulse-app.json`) that a bundle author includes at the root.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct BundleManifest {
    /// Stable app identifier (e.g. `"author.room-eq"`). Preserved across updates.
    pub id: Option<String>,
    pub name: Option<String>,
    pub description: Option<String>,
    pub version: Option<String>,
    pub min_impulse_version: Option<String>,
    pub sdk_api: Option<u32>,
    pub author: Option<String>,
    pub homepage: Option<String>,
    pub repository: Option<String>,
    pub entry: Option<String>,
    #[serde(default)]
    pub permissions: Vec<AppPermission>,
    #[serde(default)]
    pub accepts: Vec<String>,
    #[serde(default)]
    pub roles: Vec<String>,
}

fn default_dsp_perms() -> Vec<AppPermission> {
    vec![AppPermission::Dsp]
}

/// Metadata for an installed or linked app.
#[derive(Debug, Clone, Serialize, Deserialize, ts_rs::TS)]
pub struct InstalledApp {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub homepage: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_impulse_version: Option<String>,
    pub kind: AppKind,
    pub entry: String,
    pub source_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<AppSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linked_path: Option<String>,
    pub sha256: Option<String>,
    #[ts(type = "number")]
    pub installed_at_unix: u64,
    #[serde(default = "default_dsp_perms")]
    pub requested_permissions: Vec<AppPermission>,
    #[serde(default = "default_dsp_perms")]
    pub granted_permissions: Vec<AppPermission>,
    #[serde(default)]
    pub accepts: Vec<String>,
    #[serde(default)]
    pub roles: Vec<String>,
}

/// Manages installed HTML apps and bundles under `root`.
#[derive(Debug, Clone)]
pub struct AppManager {
    root: PathBuf,
}

impl AppManager {
    pub fn new(root: PathBuf) -> Self {
        let _ = std::fs::create_dir_all(&root);
        Self { root }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Return all installed and linked apps, newest first.
    pub fn list(&self) -> Vec<InstalledApp> {
        let Ok(entries) = std::fs::read_dir(&self.root) else {
            return Vec::new();
        };
        let mut user_apps = Vec::new();
        for entry in entries.flatten() {
            if !entry.path().is_dir() {
                continue;
            }
            if let Some(meta) = read_meta(&entry.path()) {
                user_apps.push(meta);
            }
        }
        user_apps.sort_by(|a, b| b.installed_at_unix.cmp(&a.installed_at_unix).then_with(|| a.name.cmp(&b.name)));
        user_apps
    }

    /// Look up one app by id.
    pub fn get(&self, id: &str) -> Option<InstalledApp> {
        if !is_safe_id(id) {
            return None;
        }
        read_meta(&self.root.join(id))
    }

    /// Check whether `app_id` currently holds `perm` (enforced server-side in Rust).
    pub fn has_permission(&self, app_id: &str, perm: AppPermission) -> bool {
        if perm == AppPermission::Dsp {
            return self.get(app_id).is_some();
        }
        self.get(app_id).is_some_and(|a| a.granted_permissions.contains(&perm))
    }

    /// Update granted permissions for an installed app (`Dsp` is always kept).
    pub fn set_permissions(&self, id: &str, perms: Vec<AppPermission>) -> Result<InstalledApp, String> {
        if !is_safe_id(id) {
            return Err(format!("invalid app id: {id:?}"));
        }
        let dir = self.root.join(id);
        let mut meta = read_meta(&dir).ok_or_else(|| format!("app {id:?} not found"))?;
        meta.granted_permissions = normalize_permissions(perms, true);
        write_meta(&dir, &meta)?;
        Ok(meta)
    }

    /// Resolve a relative file path inside an installed or linked app safely (blocks path traversal).
    pub fn resolve_asset(&self, id: &str, rel_path: &str) -> Option<PathBuf> {
        if !is_safe_id(id) {
            return None;
        }
        let rel = sanitize_rel_path(rel_path)?;
        if matches!(
            rel.as_os_str().to_str(),
            Some(META_FILE | LEGACY_META_FILE | STORAGE_FILE)
        ) {
            return None;
        }
        let app_dir = match self.get(id) {
            Some(meta) if meta.kind == AppKind::LinkedDir => PathBuf::from(meta.linked_path?),
            Some(_) => self.root.join(id),
            None => return None,
        };
        let full = app_dir.join(&rel);
        let canon_root = std::fs::canonicalize(&app_dir).ok()?;
        let canon_file = std::fs::canonicalize(&full).ok()?;
        if canon_file.starts_with(&canon_root) && canon_file.is_file() {
            Some(canon_file)
        } else {
            None
        }
    }

    /// Link a local developer folder in place (no copying) so edits are live on Reload.
    /// Removing a linked app only removes its metadata folder — never the developer's source files.
    pub fn link_local_dir(&self, path: &Path, custom_name: Option<&str>) -> Result<InstalledApp, String> {
        if !path.is_dir() {
            return Err(format!("expected a folder to link: {}", path.display()));
        }
        let canon = std::fs::canonicalize(path).map_err(|e| format!("cannot resolve folder: {e}"))?;
        let manifest = read_manifest(&canon);
        if let Some(m) = manifest.as_ref() {
            check_min_impulse_version(m.min_impulse_version.as_deref())?;
        }
        let entry = resolve_entry(&canon, manifest.as_ref())?;
        let fallback_name = custom_name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| {
                canon
                    .file_name()
                    .and_then(|s| s.to_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Linked App")
                    .to_string()
            });
        let linked_str = canon.to_string_lossy().into_owned();
        let id = resolve_app_id(manifest.as_ref(), &fallback_name, Some(&linked_str))?;
        let meta_dir = self.root.join(&id);
        let prev_granted = read_meta(&meta_dir).map(|m| m.granted_permissions);
        std::fs::create_dir_all(&meta_dir).map_err(|e| format!("cannot create app metadata dir: {e}"))?;

        let requested = normalize_permissions(
            manifest.as_ref().map(|m| m.permissions.clone()).unwrap_or_default(),
            true,
        );
        let granted = normalize_permissions(prev_granted.unwrap_or_else(default_dsp_perms), true);
        let meta = InstalledApp {
            id,
            name: manifest.as_ref().and_then(|m| m.name.clone()).unwrap_or(fallback_name),
            description: manifest.as_ref().and_then(|m| m.description.clone()),
            version: manifest.as_ref().and_then(|m| m.version.clone()),
            author: manifest.as_ref().and_then(|m| m.author.clone()),
            homepage: manifest.as_ref().and_then(|m| m.homepage.clone()),
            min_impulse_version: manifest.as_ref().and_then(|m| m.min_impulse_version.clone()),
            kind: AppKind::LinkedDir,
            entry,
            source_url: None,
            source: None,
            linked_path: Some(linked_str),
            sha256: None,
            installed_at_unix: now_unix(),
            requested_permissions: requested,
            granted_permissions: granted,
            accepts: manifest.as_ref().map(|m| m.accepts.clone()).unwrap_or_default(),
            roles: manifest.as_ref().map(|m| m.roles.clone()).unwrap_or_default(),
        };
        write_meta(&meta_dir, &meta)?;
        Ok(meta)
    }

    fn storage_file(&self, app_id: &str) -> Result<PathBuf, String> {
        if !is_safe_id(app_id) || self.get(app_id).is_none() {
            return Err(format!("app {app_id:?} not found"));
        }
        Ok(self.root.join(app_id).join(STORAGE_FILE))
    }

    fn read_storage_map(&self, app_id: &str) -> Result<serde_json::Map<String, serde_json::Value>, String> {
        let path = self.storage_file(app_id)?;
        let Ok(bytes) = std::fs::read(&path) else {
            return Ok(serde_json::Map::new());
        };
        serde_json::from_slice(&bytes).map_err(|e| format!("corrupt app storage: {e}"))
    }

    fn write_storage_map(&self, app_id: &str, map: &serde_json::Map<String, serde_json::Value>) -> Result<(), String> {
        let path = self.storage_file(app_id)?;
        let bytes = serde_json::to_vec_pretty(map).map_err(|e| format!("serialize storage: {e}"))?;
        if bytes.len() > MAX_STORAGE_BYTES {
            return Err(format!("app storage exceeds {} MiB limit", MAX_STORAGE_BYTES / (1024 * 1024)));
        }
        std::fs::write(&path, bytes).map_err(|e| format!("write storage: {e}"))
    }

    pub fn storage_get(&self, app_id: &str, key: &str) -> Result<serde_json::Value, String> {
        let map = self.read_storage_map(app_id)?;
        Ok(map.get(key).cloned().unwrap_or(serde_json::Value::Null))
    }

    pub fn storage_set(&self, app_id: &str, key: &str, value: serde_json::Value) -> Result<(), String> {
        if key.is_empty() || key.len() > 256 {
            return Err("storage key must be 1..=256 characters".into());
        }
        let mut map = self.read_storage_map(app_id)?;
        map.insert(key.to_string(), value);
        self.write_storage_map(app_id, &map)
    }

    pub fn storage_delete(&self, app_id: &str, key: &str) -> Result<bool, String> {
        let mut map = self.read_storage_map(app_id)?;
        let removed = map.remove(key).is_some();
        if removed {
            self.write_storage_map(app_id, &map)?;
        }
        Ok(removed)
    }

    pub fn storage_keys(&self, app_id: &str) -> Result<Vec<String>, String> {
        let map = self.read_storage_map(app_id)?;
        let mut keys: Vec<String> = map.keys().cloned().collect();
        keys.sort();
        Ok(keys)
    }

    /// Install an app from a GitHub / GitLab / Forgejo / Gitea / Codeberg repo,
    /// an `impulse-release.json` URL, or a direct `.html` / `.zip` URL.
    pub async fn install_from_url(&self, input: &str, custom_name: Option<&str>) -> Result<InstalledApp, String> {
        let target = parse_install_target(input)?;
        let resolved = resolve_target(&target).await?;
        self.download_and_install_release(&resolved, custom_name, None).await
    }

    /// Download a resolved forge/URL release, verify SHA-256 & `min_impulse_version`,
    /// and install (or update in place under `existing_id`).
    async fn download_and_install_release(
        &self,
        resolved: &crate::forge::ResolvedRelease,
        custom_name: Option<&str>,
        existing_id: Option<&str>,
    ) -> Result<InstalledApp, String> {
        check_min_impulse_version(resolved.min_impulse_version.as_deref())?;

        let parsed = reqwest::Url::parse(&resolved.download_url)
            .map_err(|e| format!("invalid download URL: {e}"))?;
        if !matches!(parsed.scheme(), "http" | "https") {
            return Err(format!(
                "only http:// and https:// downloads are supported (got {}://)",
                parsed.scheme()
            ));
        }

        let client = http_client()?;
        let response = client
            .get(parsed.clone())
            .send()
            .await
            .map_err(|e| format!("download failed: {e}"))?;
        if !response.status().is_success() {
            return Err(format!("download failed with HTTP {}", response.status()));
        }
        if let Some(len) = response.content_length()
            && len as usize > MAX_BUNDLE_BYTES
        {
            return Err(format!("bundle is too large ({len} bytes > {MAX_BUNDLE_BYTES} byte limit)"));
        }
        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_lowercase();

        let bytes = response.bytes().await.map_err(|e| format!("reading response body failed: {e}"))?;
        if bytes.len() > MAX_BUNDLE_BYTES {
            return Err(format!("bundle exceeds {} MiB limit", MAX_BUNDLE_BYTES / (1024 * 1024)));
        }

        if let Some(expected_sha) = resolved.sha256.as_deref() {
            let actual = sha256_hex(&bytes);
            if !actual.eq_ignore_ascii_case(expected_sha) {
                return Err(format!(
                    "SHA-256 verification failed for {} (expected {expected_sha}, got {actual})",
                    resolved.asset_name
                ));
            }
        }

        let fallback_name = custom_name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| {
                resolved
                    .source
                    .repo
                    .as_deref()
                    .and_then(|r| r.rsplit('/').next())
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
            })
            .unwrap_or_else(|| name_from_url(&parsed));

        self.install_bytes(
            &bytes,
            &fallback_name,
            Some(&resolved.source.url),
            Some(&resolved.source),
            resolved.version.as_deref(),
            Some(&content_type),
            &resolved.asset_name,
            existing_id,
        )
    }

    /// Re-resolve and update an installed remote app in place, preserving
    /// `.storage.json` and previously granted permissions (never auto-granting
    /// newly requested permissions).
    pub async fn refresh_from_url(&self, id: &str) -> Result<InstalledApp, String> {
        let existing = self.get(id).ok_or_else(|| format!("app {id:?} not found"))?;
        let source = existing.source.clone().or_else(|| {
            existing.source_url.as_deref().and_then(|u| match parse_install_target(u).ok()? {
                crate::forge::ParsedTarget::Known(s) => Some(s),
                crate::forge::ParsedTarget::AutoDetectRepo { url, .. } => Some(AppSource {
                    forge: ForgeKind::DirectUrl,
                    host: None,
                    repo: None,
                    url,
                    etag: None,
                    release_tag: None,
                }),
            })
        });
        let Some(src) = source else {
            return Err(format!("app {:?} has no remote source to update from", existing.name));
        };
        let client = http_client()?;
        let resolved = resolve_source(&client, &src, false)
            .await?
            .ok_or_else(|| "no release returned by remote".to_string())?;
        self.download_and_install_release(&resolved, Some(&existing.name), Some(&existing.id))
            .await
    }

    /// Check all installed forge/release-backed apps for newer SemVer versions,
    /// using HTTP ETags (`If-None-Match`) to stay within unauthenticated rate limits.
    pub async fn check_updates(&self) -> Vec<AppUpdateInfo> {
        let apps = self.list();
        let Ok(client) = http_client() else {
            return Vec::new();
        };

        let mut results = Vec::new();
        for app in apps {
            let Some(src) = app.source.clone() else {
                continue;
            };
            if src.forge == ForgeKind::DirectUrl {
                continue;
            }
            let current_ver = app
                .version
                .clone()
                .or_else(|| src.release_tag.as_deref().map(strip_v_prefix).map(str::to_string));

            match resolve_source(&client, &src, true).await {
                Ok(None) => {
                    // 304 Not Modified -> up to date without burning rate limit
                    results.push(AppUpdateInfo {
                        id: app.id,
                        current_version: current_ver.clone(),
                        latest_version: current_ver,
                        update_available: false,
                        compatible: true,
                        incompatibility_reason: None,
                        forge: Some(src.forge),
                        release_url: Some(src.url),
                        release_notes: None,
                        error: None,
                    });
                }
                Ok(Some(rel)) => {
                    // Persist fresh ETag so future checks get 304s
                    if rel.etag != src.etag && is_safe_id(&app.id) {
                        let dir = self.root.join(&app.id);
                        if let Some(mut meta) = read_meta(&dir)
                            && let Some(msrc) = meta.source.as_mut()
                        {
                            msrc.etag = rel.etag.clone();
                            let _ = write_meta(&dir, &meta);
                        }
                    }
                    let update_available = is_newer_version(current_ver.as_deref(), rel.version.as_deref());
                    let (compatible, incompatibility_reason) =
                        match check_min_impulse_version(rel.min_impulse_version.as_deref()) {
                            Ok(()) => (true, None),
                            Err(reason) => (false, Some(reason)),
                        };
                    results.push(AppUpdateInfo {
                        id: app.id,
                        current_version: current_ver,
                        latest_version: rel.version,
                        update_available,
                        compatible,
                        incompatibility_reason,
                        forge: Some(src.forge),
                        release_url: rel.release_url.or(Some(src.url)),
                        release_notes: rel.release_notes,
                        error: None,
                    });
                }
                Err(e) => {
                    results.push(AppUpdateInfo {
                        id: app.id,
                        current_version: current_ver,
                        latest_version: None,
                        update_available: false,
                        compatible: true,
                        incompatibility_reason: None,
                        forge: Some(src.forge),
                        release_url: Some(src.url),
                        release_notes: None,
                        error: Some(e),
                    });
                }
            }
        }
        results
    }

    /// Install a local `.html` file, `.zip` bundle, or directory.
    pub fn install_from_path(&self, path: &Path, custom_name: Option<&str>) -> Result<InstalledApp, String> {
        if !path.exists() {
            return Err(format!("path does not exist: {}", path.display()));
        }
        let fallback_name = custom_name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| {
                path.file_stem()
                    .and_then(|s| s.to_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Local App")
                    .to_string()
            });

        if path.is_dir() {
            let manifest = read_manifest(path);
            if let Some(m) = manifest.as_ref() {
                check_min_impulse_version(m.min_impulse_version.as_deref())?;
            }
            let id = resolve_app_id(manifest.as_ref(), &fallback_name, None)?;
            let target = self.root.join(&id);
            let prev_granted = read_meta(&target).map(|m| m.granted_permissions);
            let staging = self.root.join(format!(".staging-{id}-{}", now_unix()));
            let _ = std::fs::remove_dir_all(&staging);
            copy_dir_recursive(path, &staging)?;
            let entry = resolve_entry(&staging, manifest.as_ref())?;
            let existing_storage = target.join(STORAGE_FILE);
            if existing_storage.is_file() {
                let _ = std::fs::copy(&existing_storage, staging.join(STORAGE_FILE));
            }
            replace_dir(&staging, &target)?;
            let requested = normalize_permissions(
                manifest.as_ref().map(|m| m.permissions.clone()).unwrap_or_default(),
                true,
            );
            let granted = normalize_permissions(prev_granted.unwrap_or_else(default_dsp_perms), true);
            let meta = InstalledApp {
                id,
                name: manifest.as_ref().and_then(|m| m.name.clone()).unwrap_or(fallback_name),
                description: manifest.as_ref().and_then(|m| m.description.clone()),
                version: manifest.as_ref().and_then(|m| m.version.clone()),
                author: manifest.as_ref().and_then(|m| m.author.clone()),
                homepage: manifest.as_ref().and_then(|m| m.homepage.clone()),
                min_impulse_version: manifest.as_ref().and_then(|m| m.min_impulse_version.clone()),
                kind: AppKind::LocalDir,
                entry,
                source_url: None,
                source: None,
                linked_path: None,
                sha256: None,
                installed_at_unix: now_unix(),
                requested_permissions: requested,
                granted_permissions: granted,
                accepts: manifest.as_ref().map(|m| m.accepts.clone()).unwrap_or_default(),
                roles: manifest.as_ref().map(|m| m.roles.clone()).unwrap_or_default(),
            };
            write_meta(&target, &meta)?;
            return Ok(meta);
        }

        let bytes = std::fs::read(path).map_err(|e| format!("failed to read {}: {e}", path.display()))?;
        if bytes.len() > MAX_BUNDLE_BYTES {
            return Err(format!("file exceeds {} MiB limit", MAX_BUNDLE_BYTES / (1024 * 1024)));
        }
        let path_hint = path.to_string_lossy();
        self.install_bytes(&bytes, &fallback_name, None, None, None, None, &path_hint, None)
    }

    /// Delete an installed or linked app.
    pub fn remove(&self, id: &str) -> Result<(), String> {
        if !is_safe_id(id) {
            return Err(format!("invalid app id: {id:?}"));
        }
        let dir = self.root.join(id);
        if dir.exists() {
            std::fs::remove_dir_all(&dir).map_err(|e| format!("failed to remove app: {e}"))?;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn install_bytes(
        &self,
        bytes: &[u8],
        fallback_name: &str,
        source_url: Option<&str>,
        source: Option<&AppSource>,
        release_version: Option<&str>,
        content_type: Option<&str>,
        path_hint: &str,
        existing_id: Option<&str>,
    ) -> Result<InstalledApp, String> {
        std::fs::create_dir_all(&self.root).map_err(|e| format!("cannot create apps dir: {e}"))?;
        let digest = sha256_hex(bytes);
        let staging = self.root.join(format!(".staging-{}", now_unix()));
        let _ = std::fs::remove_dir_all(&staging);
        std::fs::create_dir_all(&staging).map_err(|e| format!("cannot create staging dir: {e}"))?;

        let is_zip = bytes.starts_with(&[0x50, 0x4B, 0x03, 0x04])
            || path_hint.to_lowercase().ends_with(".zip")
            || content_type.is_some_and(|ct| ct.contains("zip"));

        let kind = if is_zip {
            if let Err(e) = extract_zip_safely(bytes, &staging).and_then(|_| unwrap_single_root_dir(&staging)) {
                let _ = std::fs::remove_dir_all(&staging);
                return Err(e);
            }
            AppKind::ZipBundle
        } else {
            std::fs::write(staging.join("index.html"), bytes)
                .map_err(|e| format!("failed to write index.html: {e}"))?;
            AppKind::SingleHtml
        };

        let manifest = read_manifest(&staging);
        if let Some(m) = manifest.as_ref()
            && let Err(e) = check_min_impulse_version(m.min_impulse_version.as_deref())
        {
            let _ = std::fs::remove_dir_all(&staging);
            return Err(e);
        }
        let entry = match resolve_entry(&staging, manifest.as_ref()) {
            Ok(e) => e,
            Err(e) => {
                let _ = std::fs::remove_dir_all(&staging);
                return Err(e);
            }
        };

        let id = match existing_id {
            Some(eid) if is_safe_id(eid) => eid.to_string(),
            _ => match resolve_app_id(manifest.as_ref(), fallback_name, source_url) {
                Ok(id) => id,
                Err(e) => {
                    let _ = std::fs::remove_dir_all(&staging);
                    return Err(e);
                }
            },
        };
        let target = self.root.join(&id);
        let prev_granted = read_meta(&target).map(|m| m.granted_permissions);

        // Preserve per-app persistent storage across in-place updates.
        let existing_storage = target.join(STORAGE_FILE);
        if existing_storage.is_file() {
            let _ = std::fs::copy(&existing_storage, staging.join(STORAGE_FILE));
        }
        replace_dir(&staging, &target)?;

        let requested = normalize_permissions(
            manifest.as_ref().map(|m| m.permissions.clone()).unwrap_or_default(),
            true,
        );
        // Never silently grant elevated permissions on install or update — keep previously
        // granted permissions on update, or start with safe `dsp` only on fresh install.
        let granted = normalize_permissions(prev_granted.unwrap_or_else(default_dsp_perms), true);

        let version = manifest
            .as_ref()
            .and_then(|m| m.version.clone())
            .or_else(|| release_version.map(str::to_string));

        let meta = InstalledApp {
            id,
            name: manifest
                .as_ref()
                .and_then(|m| m.name.clone())
                .unwrap_or_else(|| fallback_name.to_string()),
            description: manifest.as_ref().and_then(|m| m.description.clone()),
            version,
            author: manifest.as_ref().and_then(|m| m.author.clone()),
            homepage: manifest
                .as_ref()
                .and_then(|m| m.homepage.clone())
                .or_else(|| source.map(|s| s.url.clone())),
            min_impulse_version: manifest.as_ref().and_then(|m| m.min_impulse_version.clone()),
            kind,
            entry,
            source_url: source_url.map(str::to_string),
            source: source.cloned(),
            linked_path: None,
            sha256: Some(digest),
            installed_at_unix: now_unix(),
            requested_permissions: requested,
            granted_permissions: granted,
            accepts: manifest.as_ref().map(|m| m.accepts.clone()).unwrap_or_default(),
            roles: manifest.as_ref().map(|m| m.roles.clone()).unwrap_or_default(),
        };
        write_meta(&target, &meta)?;
        Ok(meta)
    }
}

fn resolve_app_id(
    manifest: Option<&BundleManifest>,
    fallback_name: &str,
    source_url: Option<&str>,
) -> Result<String, String> {
    if let Some(raw_id) = manifest.and_then(|m| m.id.as_deref()).map(str::trim).filter(|s| !s.is_empty()) {
        if !is_safe_id(raw_id) {
            return Err(format!(
                "invalid manifest id {raw_id:?}: use letters, digits, '.', '-', or '_' (no '..')"
            ));
        }
        return Ok(raw_id.to_ascii_lowercase());
    }
    Ok(slug_for(fallback_name, source_url))
}

fn normalize_permissions(mut list: Vec<AppPermission>, include_dsp: bool) -> Vec<AppPermission> {
    if include_dsp && !list.contains(&AppPermission::Dsp) {
        list.insert(0, AppPermission::Dsp);
    }
    let mut out = Vec::with_capacity(list.len());
    for p in AppPermission::ALL {
        if list.contains(&p) {
            out.push(p);
        }
    }
    out
}

fn read_meta(dir: &Path) -> Option<InstalledApp> {
    let bytes = std::fs::read(dir.join(META_FILE))
        .or_else(|_| std::fs::read(dir.join(LEGACY_META_FILE)))
        .ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn write_meta(dir: &Path, meta: &InstalledApp) -> Result<(), String> {
    let json = serde_json::to_vec_pretty(meta).map_err(|e| format!("serialize app metadata: {e}"))?;
    std::fs::write(dir.join(META_FILE), json).map_err(|e| format!("write app metadata: {e}"))
}

fn read_manifest(dir: &Path) -> Option<BundleManifest> {
    let bytes = std::fs::read(dir.join("impulse-app.json"))
        .or_else(|_| std::fs::read(dir.join("avrcal-app.json")))
        .ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn resolve_entry(dir: &Path, manifest: Option<&BundleManifest>) -> Result<String, String> {
    if let Some(entry) = manifest.and_then(|m| m.entry.as_deref()) {
        let rel = sanitize_rel_path(entry).ok_or_else(|| format!("invalid manifest entry path: {entry:?}"))?;
        if dir.join(&rel).is_file() {
            return Ok(rel.to_string_lossy().replace('\\', "/"));
        }
        return Err(format!("manifest entry {entry:?} does not exist in bundle"));
    }
    if dir.join("index.html").is_file() {
        return Ok("index.html".into());
    }
    let htmls: Vec<String> = std::fs::read_dir(dir)
        .map_err(|e| format!("read bundle dir: {e}"))?
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            if p.is_file()
                && p.extension()
                    .and_then(|s| s.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("html"))
            {
                p.file_name().and_then(|n| n.to_str()).map(str::to_string)
            } else {
                None
            }
        })
        .collect();
    if htmls.len() == 1 {
        Ok(htmls[0].clone())
    } else {
        Err("bundle must contain an index.html (or impulse-app.json with an entry field)".into())
    }
}

fn extract_zip_safely(bytes: &[u8], dest: &Path) -> Result<(), String> {
    let mut archive = ZipArchive::new(Cursor::new(bytes)).map_err(|e| format!("invalid zip archive: {e}"))?;
    let mut total_written = 0u64;
    for i in 0..archive.len() {
        let mut file = archive.by_index(i).map_err(|e| format!("zip entry error: {e}"))?;
        let Some(rel) = file.enclosed_name().map(|p| p.to_path_buf()) else {
            return Err(format!("zip archive contains unsafe path: {:?}", file.name()));
        };
        if rel.components().any(|c| matches!(c, Component::Normal(s) if s == "__MACOSX")) {
            continue;
        }
        let out_path = dest.join(&rel);
        if file.is_dir() {
            std::fs::create_dir_all(&out_path).map_err(|e| format!("mkdir {}: {e}", rel.display()))?;
        } else {
            if let Some(parent) = out_path.parent() {
                std::fs::create_dir_all(parent).map_err(|e| format!("mkdir parent: {e}"))?;
            }
            let mut out_file = std::fs::File::create(&out_path).map_err(|e| format!("create {}: {e}", rel.display()))?;
            let written = std::io::copy(&mut file, &mut out_file).map_err(|e| format!("extract {}: {e}", rel.display()))?;
            total_written += written;
            if total_written > MAX_EXTRACTED_BYTES {
                return Err("zip archive exceeds maximum extracted size limit (100 MiB)".into());
            }
        }
    }
    Ok(())
}

fn unwrap_single_root_dir(dir: &Path) -> Result<(), String> {
    if dir.join("index.html").is_file()
        || dir.join("impulse-app.json").is_file()
        || dir.join("avrcal-app.json").is_file()
    {
        return Ok(());
    }
    let entries: Vec<PathBuf> = std::fs::read_dir(dir)
        .map_err(|e| format!("read staging dir: {e}"))?
        .flatten()
        .map(|e| e.path())
        .collect();
    if entries.len() == 1 && entries[0].is_dir() {
        let inner = &entries[0];
        let tmp = dir.with_file_name(format!("{}-unwrap", dir.file_name().unwrap().to_string_lossy()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::rename(inner, &tmp).map_err(|e| format!("unwrap rename: {e}"))?;
        std::fs::remove_dir_all(dir).map_err(|e| format!("unwrap cleanup: {e}"))?;
        std::fs::rename(&tmp, dir).map_err(|e| format!("unwrap finish: {e}"))?;
    }
    Ok(())
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dst).map_err(|e| format!("mkdir {}: {e}", dst.display()))?;
    for entry in std::fs::read_dir(src).map_err(|e| format!("read dir {}: {e}", src.display()))? {
        let entry = entry.map_err(|e| format!("dir entry: {e}"))?;
        let path = entry.path();
        let target = dst.join(entry.file_name());
        if path.is_dir() {
            copy_dir_recursive(&path, &target)?;
        } else if path.is_file() {
            std::fs::copy(&path, &target).map_err(|e| format!("copy {}: {e}", path.display()))?;
        }
    }
    Ok(())
}

fn replace_dir(staging: &Path, target: &Path) -> Result<(), String> {
    if target.exists() {
        std::fs::remove_dir_all(target).map_err(|e| format!("replace existing app: {e}"))?;
    }
    std::fs::rename(staging, target).map_err(|e| format!("commit installed app: {e}"))
}

fn is_safe_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 80
        && !id.starts_with('.')
        && !id.ends_with('.')
        && !id.contains("..")
        && id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

fn sanitize_rel_path(rel: &str) -> Option<PathBuf> {
    let trimmed = rel.trim_start_matches('/');
    let mut out = PathBuf::new();
    for comp in Path::new(trimmed).components() {
        match comp {
            Component::Normal(part) => out.push(part),
            Component::CurDir => {}
            _ => return None,
        }
    }
    if out.as_os_str().is_empty() { None } else { Some(out) }
}

fn slug_for(name: &str, source_url: Option<&str>) -> String {
    let mut slug: String = name
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    while slug.contains("--") {
        slug = slug.replace("--", "-");
    }
    let slug = slug.trim_matches('-');
    let base = if slug.is_empty() { "app" } else { &slug[..slug.len().min(40)] };
    let hash_input = source_url.unwrap_or(name);
    let short_hash = &sha256_hex(hash_input.as_bytes())[..8];
    format!("{base}-{short_hash}")
}

fn name_from_url(url: &reqwest::Url) -> String {
    let seg = url
        .path_segments()
        .and_then(|mut s| s.rfind(|part| !part.is_empty()))
        .unwrap_or("web-app");
    let stem = seg
        .strip_suffix(".html")
        .or_else(|| seg.strip_suffix(".htm"))
        .or_else(|| seg.strip_suffix(".zip"))
        .unwrap_or(seg);
    if stem.is_empty() || stem.eq_ignore_ascii_case("index") {
        url.host_str().unwrap_or("Web App").to_string()
    } else {
        stem.to_string()
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

fn now_unix() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn installs_single_html_and_zip_bundle_with_manifest_id_and_version_gate() {
        let tmp = tempfile::tempdir().unwrap();
        let mgr = AppManager::new(tmp.path().join("apps"));
        assert!(mgr.list().is_empty());

        let html_path = tmp.path().join("my-tool.html");
        std::fs::write(&html_path, "<!doctype html><html><body>Hello</body></html>").unwrap();
        let single = mgr.install_from_path(&html_path, None).unwrap();
        assert_eq!(single.kind, AppKind::SingleHtml);
        assert!(mgr.has_permission(&single.id, AppPermission::Dsp));
        assert!(!mgr.has_permission(&single.id, AppPermission::AvrRead));

        // Grant permission explicitly
        let updated = mgr
            .set_permissions(&single.id, vec![AppPermission::AvrRead, AppPermission::Files])
            .unwrap();
        assert!(updated.granted_permissions.contains(&AppPermission::Dsp));
        assert!(mgr.has_permission(&single.id, AppPermission::AvrRead));
        assert!(mgr.has_permission(&single.id, AppPermission::Files));
        assert!(!mgr.has_permission(&single.id, AppPermission::AvrWrite));

        // Zip bundle with stable manifest id, version, accepts/roles, and permissions
        let zip_path = tmp.path().join("bundle-v1.zip");
        {
            let file = std::fs::File::create(&zip_path).unwrap();
            let mut zw = zip::ZipWriter::new(file);
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file("release-v1/impulse-app.json", opts).unwrap();
            zw.write_all(
                br#"{
                    "id": "author.cool-eq",
                    "name": "Cool EQ",
                    "version": "1.0.0",
                    "min_impulse_version": "0.1.0",
                    "entry": "main.html",
                    "permissions": ["measurements", "avr:read"],
                    "accepts": ["measurement_set"],
                    "roles": ["calibration"]
                }"#,
            )
            .unwrap();
            zw.start_file("release-v1/main.html", opts).unwrap();
            zw.write_all(b"<html><body>v1</body></html>").unwrap();
            zw.finish().unwrap();
        }
        let bundle = mgr.install_from_path(&zip_path, None).unwrap();
        assert_eq!(bundle.id, "author.cool-eq");
        assert_eq!(bundle.version.as_deref(), Some("1.0.0"));
        assert_eq!(bundle.accepts, vec!["measurement_set"]);
        assert_eq!(bundle.roles, vec!["calibration"]);
        assert!(!mgr.has_permission(&bundle.id, AppPermission::AvrRead));

        // Store per-app state + grant measurements, then install v1.1.0 under same manifest id
        mgr.storage_set(&bundle.id, "preset", serde_json::json!("cinema")).unwrap();
        mgr.set_permissions(&bundle.id, vec![AppPermission::Measurements]).unwrap();

        let zip_v2 = tmp.path().join("bundle-v2.zip");
        {
            let file = std::fs::File::create(&zip_v2).unwrap();
            let mut zw = zip::ZipWriter::new(file);
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file("impulse-app.json", opts).unwrap();
            zw.write_all(
                br#"{
                    "id": "author.cool-eq",
                    "name": "Cool EQ",
                    "version": "1.1.0",
                    "permissions": ["measurements", "avr:write"]
                }"#,
            )
            .unwrap();
            zw.start_file("index.html", opts).unwrap();
            zw.write_all(b"<html><body>v1.1</body></html>").unwrap();
            zw.finish().unwrap();
        }
        let upgraded = mgr.install_from_path(&zip_v2, None).unwrap();
        assert_eq!(upgraded.id, "author.cool-eq");
        assert_eq!(upgraded.version.as_deref(), Some("1.1.0"));
        // Storage and prior grants survive, newly requested avr:write is NOT auto-granted!
        assert_eq!(mgr.storage_get(&upgraded.id, "preset").unwrap(), serde_json::json!("cinema"));
        assert!(mgr.has_permission(&upgraded.id, AppPermission::Measurements));
        assert!(!mgr.has_permission(&upgraded.id, AppPermission::AvrWrite));

        // Bundle requiring future Impulse version is rejected cleanly
        let zip_future = tmp.path().join("bundle-future.zip");
        {
            let file = std::fs::File::create(&zip_future).unwrap();
            let mut zw = zip::ZipWriter::new(file);
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file("impulse-app.json", opts).unwrap();
            zw.write_all(br#"{"id":"author.future","min_impulse_version":"99.0.0"}"#).unwrap();
            zw.start_file("index.html", opts).unwrap();
            zw.write_all(b"<html></html>").unwrap();
            zw.finish().unwrap();
        }
        assert!(mgr.install_from_path(&zip_future, None).unwrap_err().contains("requires Impulse 99.0.0"));
    }

    #[test]
    fn linked_dev_folder_serves_live_edits_and_keeps_source_on_remove_and_isolates_storage() {
        let tmp = tempfile::tempdir().unwrap();
        let mgr = AppManager::new(tmp.path().join("apps"));

        let dev_dir = tmp.path().join("my-dev-app");
        std::fs::create_dir_all(&dev_dir).unwrap();
        std::fs::write(dev_dir.join("index.html"), "<html>v1</html>").unwrap();

        let other_dir = tmp.path().join("other-app");
        std::fs::create_dir_all(&other_dir).unwrap();
        std::fs::write(other_dir.join("index.html"), "<html>other</html>").unwrap();

        let linked = mgr.link_local_dir(&dev_dir, None).unwrap();
        let other = mgr.link_local_dir(&other_dir, None).unwrap();
        assert_eq!(linked.kind, AppKind::LinkedDir);
        let resolved = mgr.resolve_asset(&linked.id, "index.html").unwrap();
        assert_eq!(std::fs::read_to_string(&resolved).unwrap(), "<html>v1</html>");

        // Live edit on disk reflects immediately without re-importing.
        std::fs::write(dev_dir.join("index.html"), "<html>v2</html>").unwrap();
        assert_eq!(std::fs::read_to_string(&resolved).unwrap(), "<html>v2</html>");

        // Isolated per-app persistent storage.
        mgr.storage_set(&linked.id, "theme", serde_json::json!("dark")).unwrap();
        assert_eq!(mgr.storage_get(&linked.id, "theme").unwrap(), serde_json::json!("dark"));
        assert_eq!(mgr.storage_get(&other.id, "theme").unwrap(), serde_json::Value::Null);
        assert_eq!(mgr.storage_keys(&linked.id).unwrap(), vec!["theme"]);
        assert!(mgr.resolve_asset(&linked.id, ".storage.json").is_none());

        // Removing the linked app must NOT delete the developer's source directory.
        mgr.remove(&linked.id).unwrap();
        assert!(dev_dir.join("index.html").is_file());
    }
}
