//! Multi-forge release resolution and SemVer version checking for Impulse apps.
//!
//! Supports:
//! - GitHub (`github.com/owner/repo` or `owner/repo`)
//! - GitLab (`gitlab.com/group/.../project` and self-hosted GitLab instances)
//! - Forgejo / Gitea / Codeberg (`codeberg.org/owner/repo` and self-hosted Forgejo/Gitea instances)
//! - Generic `impulse-release.json` manifests (static sites, S3/R2, custom hosts)
//! - Direct `.zip` / `.html` HTTP(S) URLs

use reqwest::header::{ACCEPT, ETAG, IF_NONE_MATCH};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::cmp::Ordering;
use std::time::Duration;

/// Impulse SDK API level currently implemented by `window.impulse`.
pub const SDK_API_VERSION: u32 = 1;

/// Supported app distribution forge / source kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "kebab-case")]
pub enum ForgeKind {
    #[serde(rename = "github")]
    GitHub,
    #[serde(rename = "gitlab")]
    GitLab,
    /// Covers Forgejo, Gitea, Codeberg, and federated Forgejo instances (shared `/api/v1` REST API).
    Forgejo,
    /// A hosted JSON release manifest (`impulse-release.json`).
    ReleaseJson,
    /// Direct `.zip` or `.html` HTTP(S) URL.
    DirectUrl,
}

/// Persisted remote origin metadata on an installed app for seamless update checks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
pub struct AppSource {
    pub forge: ForgeKind,
    /// Origin URL for forge API calls (e.g., `"https://github.com"`, `"https://codeberg.org"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    /// Repository path on the forge (e.g., `"owner/repo"` or `"group/subgroup/repo"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    /// Canonical source URL or repository page URL.
    pub url: String,
    /// Cached HTTP ETag for conditional `If-None-Match` update checks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub etag: Option<String>,
    /// Installed release tag (e.g., `"v1.2.0"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_tag: Option<String>,
}

/// Resolved latest release ready to download or compare against an installed version.
#[derive(Debug, Clone, Serialize)]
pub struct ResolvedRelease {
    pub source: AppSource,
    pub version: Option<String>,
    pub release_tag: Option<String>,
    pub download_url: String,
    pub asset_name: String,
    pub sha256: Option<String>,
    pub min_impulse_version: Option<String>,
    pub release_url: Option<String>,
    pub release_notes: Option<String>,
    pub etag: Option<String>,
}

/// Result of checking a single installed app for updates.
#[derive(Debug, Clone, Serialize)]
pub struct AppUpdateInfo {
    pub id: String,
    pub current_version: Option<String>,
    pub latest_version: Option<String>,
    pub update_available: bool,
    pub compatible: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub incompatibility_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forge: Option<ForgeKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_notes: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Result of parsing a user-entered install target string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParsedTarget {
    Known(AppSource),
    /// A custom HTTPS repository URL whose forge type (Forgejo/Gitea vs GitLab vs direct URL)
    /// will be auto-detected at fetch time.
    AutoDetectRepo {
        origin: String,
        repo: String,
        url: String,
    },
}

/// Parse a user-entered URL or `owner/repo` shorthand into a target.
pub fn parse_install_target(input: &str) -> Result<ParsedTarget, String> {
    let trimmed = input.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err("URL or repository is empty".into());
    }

    // Explicit forge shorthand prefixes: `gh:owner/repo`, `gl:group/repo`, `fj:host/owner/repo`, `cb:owner/repo`
    if let Some(rest) = trimmed.strip_prefix("gh:").or_else(|| trimmed.strip_prefix("github:")) {
        let repo = clean_repo_path(rest)?;
        return Ok(ParsedTarget::Known(AppSource {
            forge: ForgeKind::GitHub,
            host: Some("https://github.com".into()),
            repo: Some(repo.clone()),
            url: format!("https://github.com/{repo}"),
            etag: None,
            release_tag: None,
        }));
    }
    if let Some(rest) = trimmed.strip_prefix("gl:").or_else(|| trimmed.strip_prefix("gitlab:")) {
        let repo = clean_repo_path(rest)?;
        return Ok(ParsedTarget::Known(AppSource {
            forge: ForgeKind::GitLab,
            host: Some("https://gitlab.com".into()),
            repo: Some(repo.clone()),
            url: format!("https://gitlab.com/{repo}"),
            etag: None,
            release_tag: None,
        }));
    }
    if let Some(rest) = trimmed.strip_prefix("cb:").or_else(|| trimmed.strip_prefix("codeberg:")) {
        let repo = clean_repo_path(rest)?;
        return Ok(ParsedTarget::Known(AppSource {
            forge: ForgeKind::Forgejo,
            host: Some("https://codeberg.org".into()),
            repo: Some(repo.clone()),
            url: format!("https://codeberg.org/{repo}"),
            etag: None,
            release_tag: None,
        }));
    }

    // Plain `owner/repo` shorthand (e.g., `alice/room-eq`) -> GitHub
    if !trimmed.contains("://") && !trimmed.starts_with('/') && !trimmed.starts_with('.') {
        let segs: Vec<&str> = trimmed.split('/').collect();
        if segs.len() == 2
            && !segs[0].contains('.')
            && !segs[0].contains(':')
            && segs.iter().all(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')))
        {
            let repo = format!("{}/{}", segs[0], segs[1].trim_end_matches(".git"));
            return Ok(ParsedTarget::Known(AppSource {
                forge: ForgeKind::GitHub,
                host: Some("https://github.com".into()),
                repo: Some(repo.clone()),
                url: format!("https://github.com/{repo}"),
                etag: None,
                release_tag: None,
            }));
        }
    }

    let parsed = reqwest::Url::parse(trimmed).map_err(|e| format!("invalid URL: {e}"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(format!(
            "only http:// and https:// URLs are supported (got {}://)",
            parsed.scheme()
        ));
    }

    let path = parsed.path().trim_matches('/');
    let lower_path = path.to_ascii_lowercase();

    // Direct release manifest JSON
    if lower_path.ends_with(".json") {
        return Ok(ParsedTarget::Known(AppSource {
            forge: ForgeKind::ReleaseJson,
            host: None,
            repo: None,
            url: trimmed.to_string(),
            etag: None,
            release_tag: None,
        }));
    }

    // Direct file downloads (.zip / .html / .htm)
    if lower_path.ends_with(".zip") || lower_path.ends_with(".html") || lower_path.ends_with(".htm") {
        return Ok(ParsedTarget::Known(AppSource {
            forge: ForgeKind::DirectUrl,
            host: None,
            repo: None,
            url: trimmed.to_string(),
            etag: None,
            release_tag: None,
        }));
    }

    let host = parsed.host_str().unwrap_or("").to_ascii_lowercase();
    let origin = format!(
        "{}://{}{}",
        parsed.scheme(),
        parsed.host_str().unwrap_or(""),
        parsed.port().map(|p| format!(":{p}")).unwrap_or_default()
    );
    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();

    if host == "github.com" || host == "www.github.com" {
        if segments.len() >= 2 {
            let repo = format!("{}/{}", segments[0], segments[1].trim_end_matches(".git"));
            return Ok(ParsedTarget::Known(AppSource {
                forge: ForgeKind::GitHub,
                host: Some("https://github.com".into()),
                repo: Some(repo.clone()),
                url: format!("https://github.com/{repo}"),
                etag: None,
                release_tag: None,
            }));
        }
    } else if host == "gitlab.com" || host == "www.gitlab.com" {
        if let Some(repo) = extract_gitlab_repo(&segments) {
            return Ok(ParsedTarget::Known(AppSource {
                forge: ForgeKind::GitLab,
                host: Some("https://gitlab.com".into()),
                repo: Some(repo.clone()),
                url: format!("https://gitlab.com/{repo}"),
                etag: None,
                release_tag: None,
            }));
        }
    } else if host == "codeberg.org" || host == "gitea.com" {
        if segments.len() >= 2 {
            let repo = format!("{}/{}", segments[0], segments[1].trim_end_matches(".git"));
            return Ok(ParsedTarget::Known(AppSource {
                forge: ForgeKind::Forgejo,
                host: Some(origin.clone()),
                repo: Some(repo.clone()),
                url: format!("{origin}/{repo}"),
                etag: None,
                release_tag: None,
            }));
        }
    } else if segments.len() >= 2 {
        // Potential self-hosted Forgejo / Gitea / GitLab repository URL
        let repo = extract_gitlab_repo(&segments)
            .unwrap_or_else(|| format!("{}/{}", segments[0], segments[1].trim_end_matches(".git")));
        return Ok(ParsedTarget::AutoDetectRepo {
            origin,
            repo,
            url: trimmed.to_string(),
        });
    }

    Ok(ParsedTarget::Known(AppSource {
        forge: ForgeKind::DirectUrl,
        host: None,
        repo: None,
        url: trimmed.to_string(),
        etag: None,
        release_tag: None,
    }))
}

fn clean_repo_path(raw: &str) -> Result<String, String> {
    let clean = raw.trim().trim_matches('/').trim_end_matches(".git");
    let parts: Vec<&str> = clean.split('/').filter(|s| !s.is_empty()).collect();
    if parts.len() < 2 {
        return Err(format!("repository must be in owner/repo form (got {raw:?})"));
    }
    Ok(parts.join("/"))
}

fn extract_gitlab_repo(segments: &[&str]) -> Option<String> {
    // GitLab allows nested groups before `/-/` (e.g. `group/sub/project/-/releases`).
    let cut = segments.iter().position(|&s| s == "-").unwrap_or(segments.len());
    let path_parts = &segments[..cut];
    if path_parts.len() < 2 {
        return None;
    }
    let mut owned: Vec<String> = path_parts.iter().map(|s| (*s).to_string()).collect();
    if let Some(last) = owned.last_mut() {
        *last = last.trim_end_matches(".git").to_string();
    }
    Some(owned.join("/"))
}

pub fn http_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .user_agent(format!("Impulse/{} (+https://impulse.audio)", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| format!("HTTP client error: {e}"))
}

/// Resolve a user-entered target (auto-detecting self-hosted Forgejo/Gitea/GitLab if needed).
pub async fn resolve_target(target: &ParsedTarget) -> Result<ResolvedRelease, String> {
    let client = http_client()?;
    match target {
        ParsedTarget::Known(src) => resolve_source(&client, src, false)
            .await?
            .ok_or_else(|| "no release found".into()),
        ParsedTarget::AutoDetectRepo { origin, repo, url } => {
            // 1) Try Forgejo / Gitea API (`/api/v1/repos/{owner}/{repo}/releases/latest`)
            let segs: Vec<&str> = repo.split('/').collect();
            if segs.len() == 2 {
                let fj_source = AppSource {
                    forge: ForgeKind::Forgejo,
                    host: Some(origin.clone()),
                    repo: Some(repo.clone()),
                    url: format!("{origin}/{repo}"),
                    etag: None,
                    release_tag: None,
                };
                if let Ok(Some(rel)) = resolve_source(&client, &fj_source, false).await {
                    return Ok(rel);
                }
            }
            // 2) Try GitLab API (`/api/v4/projects/{encoded}/releases`)
            let gl_source = AppSource {
                forge: ForgeKind::GitLab,
                host: Some(origin.clone()),
                repo: Some(repo.clone()),
                url: format!("{origin}/{repo}"),
                etag: None,
                release_tag: None,
            };
            if let Ok(Some(rel)) = resolve_source(&client, &gl_source, false).await {
                return Ok(rel);
            }
            // 3) Fallback: treat as direct URL (e.g. a hosted single-page HTML app)
            Ok(ResolvedRelease {
                source: AppSource {
                    forge: ForgeKind::DirectUrl,
                    host: None,
                    repo: None,
                    url: url.clone(),
                    etag: None,
                    release_tag: None,
                },
                version: None,
                release_tag: None,
                download_url: url.clone(),
                asset_name: name_hint_from_url(url),
                sha256: None,
                min_impulse_version: None,
                release_url: None,
                release_notes: None,
                etag: None,
            })
        }
    }
}

/// Fetch the latest release for a known [`AppSource`].
/// When `use_etag` is true and the remote returns `304 Not Modified`, returns `Ok(None)`.
pub async fn resolve_source(
    client: &reqwest::Client,
    source: &AppSource,
    use_etag: bool,
) -> Result<Option<ResolvedRelease>, String> {
    match source.forge {
        ForgeKind::GitHub => resolve_github(client, source, use_etag).await,
        ForgeKind::Forgejo => resolve_forgejo(client, source, use_etag).await,
        ForgeKind::GitLab => resolve_gitlab(client, source, use_etag).await,
        ForgeKind::ReleaseJson => resolve_release_json(client, source, use_etag).await,
        ForgeKind::DirectUrl => Ok(Some(ResolvedRelease {
            source: source.clone(),
            version: None,
            release_tag: None,
            download_url: source.url.clone(),
            asset_name: name_hint_from_url(&source.url),
            sha256: None,
            min_impulse_version: None,
            release_url: None,
            release_notes: None,
            etag: None,
        })),
    }
}

async fn get_json_with_etag(
    client: &reqwest::Client,
    url: &str,
    etag: Option<&str>,
    extra_accept: Option<&str>,
) -> Result<Option<(Value, Option<String>)>, String> {
    let mut req = client.get(url).header(ACCEPT, extra_accept.unwrap_or("application/json"));
    if let Some(tag) = etag {
        req = req.header(IF_NONE_MATCH, tag);
    }
    let resp = req.send().await.map_err(|e| format!("request failed ({url}): {e}"))?;
    if resp.status() == reqwest::StatusCode::NOT_MODIFIED {
        return Ok(None);
    }
    if !resp.status().is_success() {
        return Err(format!("HTTP {} from {url}", resp.status()));
    }
    let next_etag = resp
        .headers()
        .get(ETAG)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let body = resp.bytes().await.map_err(|e| format!("reading response from {url}: {e}"))?;
    let json: Value = serde_json::from_slice(&body).map_err(|e| format!("invalid JSON from {url}: {e}"))?;
    Ok(Some((json, next_etag)))
}

async fn resolve_github(
    client: &reqwest::Client,
    source: &AppSource,
    use_etag: bool,
) -> Result<Option<ResolvedRelease>, String> {
    let repo = source.repo.as_deref().ok_or("missing GitHub repository")?;
    let api_url = format!("https://api.github.com/repos/{repo}/releases/latest");
    let etag = if use_etag { source.etag.as_deref() } else { None };
    let Some((json, next_etag)) =
        get_json_with_etag(client, &api_url, etag, Some("application/vnd.github+json")).await?
    else {
        return Ok(None);
    };
    Ok(Some(parse_github_or_forgejo_release(source, &json, next_etag)?))
}

async fn resolve_forgejo(
    client: &reqwest::Client,
    source: &AppSource,
    use_etag: bool,
) -> Result<Option<ResolvedRelease>, String> {
    let origin = source.host.as_deref().unwrap_or("https://codeberg.org").trim_end_matches('/');
    let repo = source.repo.as_deref().ok_or("missing Forgejo/Gitea repository")?;
    let api_url = format!("{origin}/api/v1/repos/{repo}/releases/latest");
    let etag = if use_etag { source.etag.as_deref() } else { None };
    let Some((json, next_etag)) = get_json_with_etag(client, &api_url, etag, None).await? else {
        return Ok(None);
    };
    Ok(Some(parse_github_or_forgejo_release(source, &json, next_etag)?))
}

async fn resolve_gitlab(
    client: &reqwest::Client,
    source: &AppSource,
    use_etag: bool,
) -> Result<Option<ResolvedRelease>, String> {
    let origin = source.host.as_deref().unwrap_or("https://gitlab.com").trim_end_matches('/');
    let repo = source.repo.as_deref().ok_or("missing GitLab project path")?;
    let encoded = percent_encode_path(repo);
    let api_url = format!("{origin}/api/v4/projects/{encoded}/releases?per_page=1");
    let etag = if use_etag { source.etag.as_deref() } else { None };
    let Some((json, next_etag)) = get_json_with_etag(client, &api_url, etag, None).await? else {
        return Ok(None);
    };
    let arr = json.as_array().ok_or("GitLab releases response was not an array")?;
    let first = arr.first().ok_or_else(|| format!("no releases published for GitLab project {repo}"))?;
    Ok(Some(parse_gitlab_release(source, first, next_etag)?))
}

#[derive(Deserialize)]
struct ReleaseJsonManifest {
    version: Option<String>,
    tag: Option<String>,
    download_url: String,
    asset_name: Option<String>,
    sha256: Option<String>,
    min_impulse_version: Option<String>,
    release_url: Option<String>,
    notes: Option<String>,
}

async fn resolve_release_json(
    client: &reqwest::Client,
    source: &AppSource,
    use_etag: bool,
) -> Result<Option<ResolvedRelease>, String> {
    let etag = if use_etag { source.etag.as_deref() } else { None };
    let Some((json, next_etag)) = get_json_with_etag(client, &source.url, etag, None).await? else {
        return Ok(None);
    };
    let manifest: ReleaseJsonManifest =
        serde_json::from_value(json).map_err(|e| format!("invalid impulse release JSON: {e}"))?;
    let mut updated_source = source.clone();
    updated_source.etag = next_etag.clone();
    updated_source.release_tag = manifest.tag.clone().or_else(|| manifest.version.clone());
    Ok(Some(ResolvedRelease {
        source: updated_source,
        version: manifest.version.as_deref().map(strip_v_prefix).map(str::to_string),
        release_tag: manifest.tag.or(manifest.version),
        asset_name: manifest
            .asset_name
            .unwrap_or_else(|| name_hint_from_url(&manifest.download_url)),
        download_url: manifest.download_url,
        sha256: manifest.sha256.map(|s| s.trim_start_matches("sha256:").to_ascii_lowercase()),
        min_impulse_version: manifest.min_impulse_version,
        release_url: manifest.release_url,
        release_notes: manifest.notes,
        etag: next_etag,
    }))
}

#[derive(Debug, Clone)]
struct AssetCandidate {
    name: String,
    url: String,
    sha256: Option<String>,
}

fn pick_best_asset(assets: &[AssetCandidate]) -> Option<&AssetCandidate> {
    // 1) Explicit impulse*.zip bundle
    if let Some(a) = assets.iter().find(|a| {
        let l = a.name.to_ascii_lowercase();
        l.ends_with(".zip") && l.contains("impulse")
    }) {
        return Some(a);
    }
    // 2) Any .zip bundle
    if let Some(a) = assets.iter().find(|a| a.name.to_ascii_lowercase().ends_with(".zip")) {
        return Some(a);
    }
    // 3) Single-file .html / .htm app
    if let Some(a) = assets.iter().find(|a| {
        let l = a.name.to_ascii_lowercase();
        l.ends_with(".html") || l.ends_with(".htm")
    }) {
        return Some(a);
    }
    None
}

/// Parse GitHub or Forgejo/Gitea `/releases/latest` JSON (they share `tag_name`, `body`, `html_url`, `assets`).
pub fn parse_github_or_forgejo_release(
    source: &AppSource,
    json: &Value,
    etag: Option<String>,
) -> Result<ResolvedRelease, String> {
    let tag = json.get("tag_name").and_then(Value::as_str).map(str::to_string);
    let version = tag.as_deref().map(strip_v_prefix).map(str::to_string);
    let html_url = json.get("html_url").and_then(Value::as_str).map(str::to_string);
    let body = json
        .get("body")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let mut candidates = Vec::new();
    if let Some(arr) = json.get("assets").and_then(Value::as_array) {
        for item in arr {
            let Some(name) = item.get("name").and_then(Value::as_str) else { continue };
            let Some(url) = item.get("browser_download_url").and_then(Value::as_str) else { continue };
            let sha256 = item
                .get("digest")
                .and_then(Value::as_str)
                .and_then(|d| d.strip_prefix("sha256:"))
                .map(|s| s.to_ascii_lowercase());
            candidates.push(AssetCandidate {
                name: name.to_string(),
                url: url.to_string(),
                sha256,
            });
        }
    }

    let picked = pick_best_asset(&candidates).ok_or_else(|| {
        format!(
            "release {} has no .zip or .html bundle asset attached",
            tag.as_deref().unwrap_or("(latest)")
        )
    })?;

    let mut updated_source = source.clone();
    updated_source.etag = etag.clone();
    updated_source.release_tag = tag.clone();

    Ok(ResolvedRelease {
        source: updated_source,
        version,
        release_tag: tag,
        download_url: picked.url.clone(),
        asset_name: picked.name.clone(),
        sha256: picked.sha256.clone(),
        min_impulse_version: None,
        release_url: html_url,
        release_notes: body,
        etag,
    })
}

/// Parse a GitLab `/api/v4/projects/:id/releases` item.
pub fn parse_gitlab_release(
    source: &AppSource,
    json: &Value,
    etag: Option<String>,
) -> Result<ResolvedRelease, String> {
    let tag = json.get("tag_name").and_then(Value::as_str).map(str::to_string);
    let version = tag.as_deref().map(strip_v_prefix).map(str::to_string);
    let html_url = json
        .get("_links")
        .and_then(|l| l.get("self"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let body = json
        .get("description")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let mut candidates = Vec::new();
    if let Some(links) = json.get("assets").and_then(|a| a.get("links")).and_then(Value::as_array) {
        for link in links {
            let Some(url) = link
                .get("direct_asset_url")
                .or_else(|| link.get("url"))
                .and_then(Value::as_str)
            else {
                continue;
            };
            let name = link
                .get("name")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| name_hint_from_url(url));
            // Also check filename from URL if display name lacks extension
            let effective_name = if name.contains('.') { name } else { name_hint_from_url(url) };
            candidates.push(AssetCandidate {
                name: effective_name,
                url: url.to_string(),
                sha256: None,
            });
        }
    }

    let picked = pick_best_asset(&candidates).ok_or_else(|| {
        format!(
            "GitLab release {} has no .zip or .html asset link attached",
            tag.as_deref().unwrap_or("(latest)")
        )
    })?;

    let mut updated_source = source.clone();
    updated_source.etag = etag.clone();
    updated_source.release_tag = tag.clone();

    Ok(ResolvedRelease {
        source: updated_source,
        version,
        release_tag: tag,
        download_url: picked.url.clone(),
        asset_name: picked.name.clone(),
        sha256: None,
        min_impulse_version: None,
        release_url: html_url,
        release_notes: body,
        etag,
    })
}

fn percent_encode_path(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

fn name_hint_from_url(url: &str) -> String {
    reqwest::Url::parse(url)
        .ok()
        .and_then(|u| u.path_segments().and_then(|mut s| s.next_back().map(str::to_string)))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "bundle.zip".into())
}

// =============================================================================
// SemVer parsing & comparison
// =============================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub pre: Option<String>,
}

pub fn strip_v_prefix(s: &str) -> &str {
    s.trim().strip_prefix('v').or_else(|| s.trim().strip_prefix('V')).unwrap_or(s.trim())
}

pub fn parse_semver(raw: &str) -> Option<SemVer> {
    let clean = strip_v_prefix(raw);
    if clean.is_empty() {
        return None;
    }
    let no_build = clean.split('+').next().unwrap_or(clean);
    let (core, pre) = match no_build.split_once('-') {
        Some((c, p)) => (c, Some(p.to_string())),
        None => (no_build, None),
    };
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some(SemVer { major, minor, patch, pre })
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (&self.pre, &other.pre) {
                (None, None) => Ordering::Equal,
                (None, Some(_)) => Ordering::Greater, // 1.0.0 > 1.0.0-beta.1
                (Some(_), None) => Ordering::Less,
                (Some(a), Some(b)) => a.cmp(b),
            })
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Returns true when `latest` is strictly newer than `current`.
pub fn is_newer_version(current: Option<&str>, latest: Option<&str>) -> bool {
    let Some(lat) = latest.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    let Some(cur) = current.map(str::trim).filter(|s| !s.is_empty()) else {
        return true;
    };
    match (parse_semver(cur), parse_semver(lat)) {
        (Some(c), Some(l)) => l > c,
        _ => strip_v_prefix(cur) != strip_v_prefix(lat),
    }
}

/// Verify that the running Impulse binary satisfies `min_impulse_version` (when specified).
pub fn check_min_impulse_version(min_required: Option<&str>) -> Result<(), String> {
    let Some(req_str) = min_required.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(());
    };
    let current_str = env!("CARGO_PKG_VERSION");
    if let (Some(req), Some(cur)) = (parse_semver(req_str), parse_semver(current_str))
        && cur < req
    {
        return Err(format!(
            "requires Impulse {req_str} or newer (currently running {current_str})"
        ));
    }
    Ok(())
}

// =============================================================================
// Impulse desktop app self-update check
// =============================================================================

const IMPULSE_RELEASES_LATEST_URL: &str =
    "https://api.github.com/repos/smartrobot/impulse/releases/latest";

/// Update status for the Impulse desktop application itself.
#[derive(Debug, Clone, Serialize)]
pub struct SelfUpdateInfo {
    pub current_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_version: Option<String>,
    pub update_available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub download_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_notes: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub published_at: Option<String>,
}

/// Check GitHub Releases for a newer version of Impulse.
pub async fn check_self_update() -> Result<SelfUpdateInfo, String> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .user_agent(format!("Impulse/{}", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| format!("HTTP client error: {e}"))?;
    let Some((json, _)) =
        get_json_with_etag(&client, IMPULSE_RELEASES_LATEST_URL, None, Some("application/vnd.github+json")).await?
    else {
        return Ok(SelfUpdateInfo {
            current_version: env!("CARGO_PKG_VERSION").to_string(),
            latest_version: None,
            update_available: false,
            release_url: None,
            download_url: None,
            asset_name: None,
            release_notes: None,
            published_at: None,
        });
    };
    Ok(parse_self_update_release(
        env!("CARGO_PKG_VERSION"),
        &json,
        std::env::consts::OS,
        std::env::consts::ARCH,
    ))
}

fn pick_platform_installer(
    assets: &[(String, String)],
    target_os: &str,
    target_arch: &str,
) -> Option<(String, String)> {
    let find_matching = |pred: &dyn Fn(&str) -> bool| -> Option<(String, String)> {
        assets
            .iter()
            .find(|(name, _)| pred(&name.to_ascii_lowercase()))
            .cloned()
    };
    match target_os {
        "windows" => find_matching(&|n| n.ends_with("-setup.exe") || n.ends_with(".exe"))
            .or_else(|| find_matching(&|n| n.ends_with(".msi"))),
        "macos" => {
            if target_arch == "aarch64" {
                find_matching(&|n| n.ends_with(".dmg") && (n.contains("aarch64") || n.contains("arm64")))
                    .or_else(|| find_matching(&|n| n.ends_with(".dmg")))
            } else {
                find_matching(&|n| n.ends_with(".dmg") && (n.contains("x64") || n.contains("x86_64")))
                    .or_else(|| find_matching(&|n| n.ends_with(".dmg")))
            }
        }
        "linux" => find_matching(&|n| n.ends_with(".appimage"))
            .or_else(|| find_matching(&|n| n.ends_with(".deb"))),
        _ => None,
    }
}

/// Parse a GitHub `/releases/latest` JSON payload into [`SelfUpdateInfo`] for a given OS/arch.
pub fn parse_self_update_release(
    current_version: &str,
    json: &Value,
    target_os: &str,
    target_arch: &str,
) -> SelfUpdateInfo {
    let tag = json.get("tag_name").and_then(Value::as_str);
    let latest_version = tag.map(strip_v_prefix).filter(|s| !s.is_empty()).map(str::to_string);
    let update_available = is_newer_version(Some(current_version), latest_version.as_deref());
    let release_url = json.get("html_url").and_then(Value::as_str).map(str::to_string);
    let release_notes = json
        .get("body")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let published_at = json.get("published_at").and_then(Value::as_str).map(str::to_string);

    let mut assets = Vec::new();
    if let Some(arr) = json.get("assets").and_then(Value::as_array) {
        for item in arr {
            if let (Some(name), Some(url)) = (
                item.get("name").and_then(Value::as_str),
                item.get("browser_download_url").and_then(Value::as_str),
            ) {
                assets.push((name.to_string(), url.to_string()));
            }
        }
    }
    let (asset_name, download_url) = match pick_platform_installer(&assets, target_os, target_arch) {
        Some((name, url)) => (Some(name), Some(url)),
        None => (None, release_url.clone()),
    };

    SelfUpdateInfo {
        current_version: strip_v_prefix(current_version).to_string(),
        latest_version,
        update_available,
        release_url,
        download_url,
        asset_name,
        release_notes,
        published_at,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_github_gitlab_codeberg_selfhosted_and_direct_urls() {
        assert_eq!(
            parse_install_target("alice/room-eq").unwrap(),
            ParsedTarget::Known(AppSource {
                forge: ForgeKind::GitHub,
                host: Some("https://github.com".into()),
                repo: Some("alice/room-eq".into()),
                url: "https://github.com/alice/room-eq".into(),
                etag: None,
                release_tag: None,
            })
        );

        assert_eq!(
            parse_install_target("https://gitlab.com/audio/team/room-eq/-/releases").unwrap(),
            ParsedTarget::Known(AppSource {
                forge: ForgeKind::GitLab,
                host: Some("https://gitlab.com".into()),
                repo: Some("audio/team/room-eq".into()),
                url: "https://gitlab.com/audio/team/room-eq".into(),
                etag: None,
                release_tag: None,
            })
        );

        assert_eq!(
            parse_install_target("https://codeberg.org/nick/cal-tool").unwrap(),
            ParsedTarget::Known(AppSource {
                forge: ForgeKind::Forgejo,
                host: Some("https://codeberg.org".into()),
                repo: Some("nick/cal-tool".into()),
                url: "https://codeberg.org/nick/cal-tool".into(),
                etag: None,
                release_tag: None,
            })
        );

        assert_eq!(
            parse_install_target("https://git.homelab.org/nick/cal-tool").unwrap(),
            ParsedTarget::AutoDetectRepo {
                origin: "https://git.homelab.org".into(),
                repo: "nick/cal-tool".into(),
                url: "https://git.homelab.org/nick/cal-tool".into(),
            }
        );

        assert!(matches!(
            parse_install_target("https://example.com/impulse-release.json").unwrap(),
            ParsedTarget::Known(AppSource { forge: ForgeKind::ReleaseJson, .. })
        ));
        assert!(matches!(
            parse_install_target("https://example.com/app.zip").unwrap(),
            ParsedTarget::Known(AppSource { forge: ForgeKind::DirectUrl, .. })
        ));
    }

    #[test]
    fn parses_forgejo_github_and_gitlab_release_payloads() {
        let src = AppSource {
            forge: ForgeKind::Forgejo,
            host: Some("https://codeberg.org".into()),
            repo: Some("nick/room-eq".into()),
            url: "https://codeberg.org/nick/room-eq".into(),
            etag: None,
            release_tag: None,
        };
        let fj_json = json!({
            "tag_name": "v1.4.2",
            "html_url": "https://codeberg.org/nick/room-eq/releases/tag/v1.4.2",
            "body": "Added crossover optimizer",
            "assets": [
                { "name": "checksums.txt", "browser_download_url": "https://codeberg.org/a/checksums.txt" },
                { "name": "room-eq-impulse.zip", "browser_download_url": "https://codeberg.org/a/room-eq-impulse.zip", "digest": "sha256:abcd1234" }
            ]
        });
        let rel = parse_github_or_forgejo_release(&src, &fj_json, Some("\"etag-1\"".into())).unwrap();
        assert_eq!(rel.version.as_deref(), Some("1.4.2"));
        assert_eq!(rel.asset_name, "room-eq-impulse.zip");
        assert_eq!(rel.sha256.as_deref(), Some("abcd1234"));

        let gl_src = AppSource {
            forge: ForgeKind::GitLab,
            host: Some("https://gitlab.com".into()),
            repo: Some("audio/room-eq".into()),
            url: "https://gitlab.com/audio/room-eq".into(),
            etag: None,
            release_tag: None,
        };
        let gl_json = json!({
            "tag_name": "v2.0.0",
            "description": "Major release",
            "_links": { "self": "https://gitlab.com/audio/room-eq/-/releases/v2.0.0" },
            "assets": {
                "links": [
                    { "name": "Impulse Bundle", "direct_asset_url": "https://gitlab.com/audio/room-eq/-/releases/v2.0.0/downloads/room-eq.zip" }
                ]
            }
        });
        let gl_rel = parse_gitlab_release(&gl_src, &gl_json, None).unwrap();
        assert_eq!(gl_rel.version.as_deref(), Some("2.0.0"));
        assert_eq!(gl_rel.asset_name, "room-eq.zip");
    }

    #[test]
    fn semver_comparison_and_min_version_checks_work() {
        assert!(is_newer_version(Some("1.2.0"), Some("1.10.0")));
        assert!(is_newer_version(Some("1.0.0-beta.1"), Some("1.0.0")));
        assert!(!is_newer_version(Some("1.2.0"), Some("v1.2.0")));
        assert!(!is_newer_version(Some("2.0.0"), Some("1.9.9")));
        assert!(check_min_impulse_version(Some("0.1.0")).is_ok());
        assert!(check_min_impulse_version(Some("99.0.0")).is_err());
    }

    #[test]
    fn self_update_picks_matching_platform_installer_and_compares_semver() {
        let rel = json!({
            "tag_name": "v0.1.4",
            "html_url": "https://github.com/example/impulse/releases/tag/v0.1.4",
            "body": "Bug fixes and improvements.",
            "published_at": "2026-12-21T18:00:00Z",
            "assets": [
                { "name": "Impulse_0.1.4_x64-setup.exe", "browser_download_url": "https://example.com/win.exe" },
                { "name": "Impulse_0.1.4_amd64.AppImage", "browser_download_url": "https://example.com/lin.AppImage" },
                { "name": "Impulse_0.1.4_amd64.deb", "browser_download_url": "https://example.com/lin.deb" },
                { "name": "Impulse_0.1.4_aarch64.dmg", "browser_download_url": "https://example.com/mac.dmg" }
            ]
        });

        let win = parse_self_update_release("0.1.3", &rel, "windows", "x86_64");
        assert!(win.update_available);
        assert_eq!(win.latest_version.as_deref(), Some("0.1.4"));
        assert_eq!(win.asset_name.as_deref(), Some("Impulse_0.1.4_x64-setup.exe"));
        assert_eq!(win.download_url.as_deref(), Some("https://example.com/win.exe"));

        let lin = parse_self_update_release("0.1.3", &rel, "linux", "x86_64");
        assert_eq!(lin.asset_name.as_deref(), Some("Impulse_0.1.4_amd64.AppImage"));

        let mac = parse_self_update_release("0.1.3", &rel, "macos", "aarch64");
        assert_eq!(mac.asset_name.as_deref(), Some("Impulse_0.1.4_aarch64.dmg"));

        let same = parse_self_update_release("0.1.4", &rel, "linux", "x86_64");
        assert!(!same.update_available);
    }
}
