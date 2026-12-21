//! Tauri custom URI scheme (`impulse://`) serving downloaded HTML apps,
//! `.zip` web bundles, and the injected `/sdk/impulse.js` bridge directly from
//! Rust with zero open TCP ports.

use crate::apps::AppManager;
use std::path::Path;
use tauri::http::{Request, Response, StatusCode, header};

/// Custom URI scheme registered with Tauri.
pub const SCHEME: &str = "impulse";
const IMPULSE_SDK_JS: &str = include_str!("../assets/impulse.js");
const IMPULSE_SDK_DTS: &str = include_str!("../../../sdk/src/types.ts");

/// Platform-appropriate origin for the `impulse` custom protocol in Tauri 2.
///
/// WebView2 on Windows maps custom schemes to `http://<scheme>.localhost`;
/// WebKitGTK (Linux) and WKWebView (macOS) use `<scheme>://localhost`.
pub fn protocol_origin() -> &'static str {
    if cfg!(target_os = "windows") {
        "http://impulse.localhost"
    } else {
        "impulse://localhost"
    }
}

/// Entry URL for an installed or built-in app on the custom protocol.
pub fn app_url(app_id: &str) -> String {
    format!("{}/apps/{app_id}/", protocol_origin())
}

/// Handle a Tauri custom-protocol request for `impulse://...`.
pub fn handle_request(apps: &AppManager, request: &Request<Vec<u8>>) -> Response<Vec<u8>> {
    let path = request.uri().path();
    let trimmed = path.trim_start_matches('/');

    if trimmed == "sdk/impulse.js" || trimmed == "sdk/avrcal.js" {
        return response_bytes(StatusCode::OK, "application/javascript; charset=utf-8", IMPULSE_SDK_JS.as_bytes().to_vec());
    }
    if trimmed == "sdk/impulse.d.ts" {
        return response_bytes(StatusCode::OK, "text/plain; charset=utf-8", IMPULSE_SDK_DTS.as_bytes().to_vec());
    }

    if let Some(rest) = trimmed.strip_prefix("apps/") {
        let (app_id, asset_path) = match rest.split_once('/') {
            Some((id, sub)) => (id, sub),
            None => (rest, ""),
        };
        if app_id.is_empty() {
            return response_bytes(StatusCode::NOT_FOUND, "text/plain; charset=utf-8", b"app id missing".to_vec());
        }
        return serve_app(apps, app_id, asset_path);
    }

    response_bytes(StatusCode::NOT_FOUND, "text/plain; charset=utf-8", b"not found".to_vec())
}

fn serve_app(apps: &AppManager, id: &str, asset_path: &str) -> Response<Vec<u8>> {
    let Some(app) = apps.get(id) else {
        return response_bytes(StatusCode::NOT_FOUND, "text/plain; charset=utf-8", b"app not found".to_vec());
    };

    let rel = if asset_path.is_empty() { &app.entry } else { asset_path };
    let is_entry = rel == app.entry;

    let Some(file_path) = apps.resolve_asset(id, rel) else {
        return response_bytes(StatusCode::NOT_FOUND, "text/plain; charset=utf-8", b"asset not found".to_vec());
    };
    let Ok(bytes) = std::fs::read(&file_path) else {
        return response_bytes(
            StatusCode::INTERNAL_SERVER_ERROR,
            "text/plain; charset=utf-8",
            b"failed to read asset".to_vec(),
        );
    };

    let mime = mime_for_path(&file_path);
    if is_entry && mime.starts_with("text/html") {
        let text = String::from_utf8_lossy(&bytes);
        let injected = inject_sdk_if_needed(&text);
        return response_bytes(StatusCode::OK, "text/html; charset=utf-8", injected.into_bytes());
    }
    response_bytes(StatusCode::OK, mime, bytes)
}

fn response_bytes(status: StatusCode, content_type: &str, body: Vec<u8>) -> Response<Vec<u8>> {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, content_type)
        .header(header::CACHE_CONTROL, "no-store")
        .body(body)
        .unwrap_or_else(|_| Response::new(Vec::new()))
}

fn inject_sdk_if_needed(html: &str) -> String {
    if html.contains("/sdk/impulse.js") || html.contains("/sdk/avrcal.js") {
        return html.to_string();
    }
    const TAG: &str = r#"<script src="/sdk/impulse.js"></script>"#;
    if let Some(pos) = html.to_lowercase().find("</head>") {
        let mut out = String::with_capacity(html.len() + TAG.len() + 1);
        out.push_str(&html[..pos]);
        out.push_str(TAG);
        out.push('\n');
        out.push_str(&html[pos..]);
        out
    } else {
        format!("{TAG}\n{html}")
    }
}

fn mime_for_path(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase().as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" => "application/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "wasm" => "application/wasm",
        "txt" | "md" => "text/plain; charset=utf-8",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protocol_serves_sdk_and_installed_apps_with_sdk_injection() {
        let tmp = tempfile::tempdir().unwrap();
        let mgr = AppManager::new(tmp.path().join("apps"));

        let req = Request::builder().uri("impulse://localhost/sdk/impulse.js").body(Vec::new()).unwrap();
        let res = handle_request(&mgr, &req);
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(res.headers().get(header::CACHE_CONTROL).unwrap(), "no-store");
        assert!(String::from_utf8(res.into_body()).unwrap().contains("global.impulse"));

        let req = Request::builder().uri("impulse://localhost/sdk/impulse.d.ts").body(Vec::new()).unwrap();
        let res = handle_request(&mgr, &req);
        assert_eq!(res.status(), StatusCode::OK);
        assert!(String::from_utf8(res.into_body()).unwrap().contains("export interface ImpulseSDK"));

        let req = Request::builder().uri("impulse://localhost/apps/missing/").body(Vec::new()).unwrap();
        let res = handle_request(&mgr, &req);
        assert_eq!(res.status(), StatusCode::NOT_FOUND);

        let html_file = tmp.path().join("custom.html");
        std::fs::write(&html_file, "<!doctype html><html><head><title>X</title></head><body>Ok</body></html>").unwrap();
        let app = mgr.install_from_path(&html_file, None).unwrap();
        let req = Request::builder().uri(format!("impulse://localhost/apps/{}/", app.id)).body(Vec::new()).unwrap();
        let res = handle_request(&mgr, &req);
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(res.headers().get(header::CACHE_CONTROL).unwrap(), "no-store");
        let body = String::from_utf8(res.into_body()).unwrap();
        assert!(body.contains(r#"<script src="/sdk/impulse.js"></script>"#));
    }
}
