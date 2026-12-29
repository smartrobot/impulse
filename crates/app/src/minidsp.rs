//! Safety-guarded MiniDSP calibration uploader over `minidsp-rs` HTTP API.
//!
//! Enforces:
//! - Explicit user target preset (`0..=3`) + `confirm_overwrite_preset` (because
//!   2x4 HD / Flex hardware cannot read back previous DSP settings).
//! - Default preservation of output **compressors/limiters**, **crossovers**,
//!   and **input PEQs** (`ezbeq`-safe).
//! - Automatic biquad synthesis at the probed device's exact internal DSP sample
//!   rate (`96 kHz` on 2x4 HD, `48 kHz` on DDRC-24 / Flex HT).
//! - Delay and FIR tap budget checks against the probed [`DeviceProfile`].

use avrcal_minidsp::{
    Biquad, ConfigUpdate, DEFAULT_PORT, MasterStatus, MiniDspClient, MiniDspSafetyPolicy, OutputUpdate, PeqFilter,
    PeqUpdate, ProbedDevice, WireDuration, validate_config_update,
};
use serde::{Deserialize, Serialize};

/// One output channel's calibration parameters to write to a MiniDSP.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct MiniDspOutputUpload {
    /// 0-based MiniDSP output index (`0..3` on 2x4 HD).
    pub output_index: usize,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub gain_db: Option<f32>,
    #[serde(default)]
    pub delay_ms: Option<f64>,
    #[serde(default)]
    pub invert: Option<bool>,
    #[serde(default)]
    pub mute: Option<bool>,
    /// High-level parametric EQ bands synthesized at the device's internal DSP rate.
    #[serde(default)]
    pub peq_filters: Vec<PeqFilter>,
    /// Optional raw MiniDSP-convention biquads (if provided, appended after `peq_filters`).
    #[serde(default)]
    pub raw_biquads: Vec<Biquad>,
    /// Bypass remaining unused output PEQ bands up to the device's band count.
    #[serde(default = "default_true")]
    pub bypass_unused_peq: bool,
    /// Optional FIR filter taps (cleared if `Some(vec![])`, untouched if `None`).
    #[serde(default)]
    pub fir_taps: Option<Vec<f32>>,
    #[serde(default)]
    pub fir_bypass: Option<bool>,
}

const fn default_true() -> bool {
    true
}

/// Request payload for `upload_minidsp`.
#[derive(Debug, Clone, Deserialize)]
pub struct MiniDspUploadRequest {
    pub host: String,
    #[serde(default = "default_port")]
    pub port: u16,
    #[serde(default)]
    pub device_index: usize,
    pub safety: MiniDspSafetyPolicy,
    pub outputs: Vec<MiniDspOutputUpload>,
}

const fn default_port() -> u16 {
    DEFAULT_PORT
}

#[derive(Debug, Clone, Serialize)]
pub struct MiniDspUploadResult {
    pub host: String,
    pub port: u16,
    pub device_index: usize,
    pub product_name: String,
    pub dsp_rate_hz: u32,
    pub preset: u8,
    pub outputs_written: usize,
    pub biquads_written: usize,
    pub fir_taps_written: usize,
    pub preserved: Vec<String>,
}

/// Probe a `minidsp-rs` server (100% read-only) and return every attached MiniDSP.
pub async fn probe_host(host: &str, port: Option<u16>) -> Result<Vec<ProbedDevice>, String> {
    let h = host.trim();
    if h.is_empty() {
        return Err("enter a minidsp-rs host or IP address".into());
    }
    let client = MiniDspClient::new(h, port.unwrap_or(DEFAULT_PORT));
    client.probe_all().await.map_err(|e| e.to_string())
}

/// Validate, synthesize biquads at the hardware DSP rate, and apply to a MiniDSP.
pub async fn execute_minidsp_upload(req: MiniDspUploadRequest) -> Result<MiniDspUploadResult, String> {
    let preset = req.safety.target_preset.ok_or_else(|| {
        "select a target MiniDSP preset slot (1–4) before uploading".to_string()
    })?;
    if !req.safety.confirm_overwrite_preset {
        return Err(format!(
            "uploading to MiniDSP Preset {} requires explicit confirmation (MiniDSP hardware cannot back up previous settings)",
            preset + 1
        ));
    }
    if req.outputs.is_empty() {
        return Err("no MiniDSP outputs specified for upload".into());
    }

    let client = MiniDspClient::new(req.host.trim(), req.port);
    let probed = client.probe_all().await.map_err(|e| e.to_string())?;
    let dev = probed.get(req.device_index).ok_or_else(|| {
        format!(
            "MiniDSP device index {} not found on {}:{} (found {})",
            req.device_index,
            client.host,
            client.port,
            probed.len()
        )
    })?;
    let profile = &dev.profile;
    if preset >= profile.preset_count {
        return Err(format!(
            "preset {} out of range for {} (supports 1–{})",
            preset + 1,
            profile.model,
            profile.preset_count
        ));
    }

    let dsp_rate = profile.dsp_rate_hz as f64;
    let mut out_updates = Vec::with_capacity(req.outputs.len());
    let mut total_biquads = 0usize;
    let mut total_fir = 0usize;

    for out in &req.outputs {
        if out.output_index >= profile.outputs {
            return Err(format!(
                "output index {} out of range for {} ({} outputs)",
                out.output_index, profile.model, profile.outputs
            ));
        }
        if let Some(d_ms) = out.delay_ms
            && (d_ms < 0.0 || d_ms > profile.max_delay_ms)
        {
            return Err(format!(
                "output {} delay {d_ms:.2} ms out of range (0..={:.1} ms)",
                out.output_index + 1,
                profile.max_delay_ms
            ));
        }

        let mut peqs: Vec<PeqUpdate> = Vec::new();
        for (idx, filt) in out.peq_filters.iter().enumerate() {
            if idx >= profile.output_peq_bands {
                return Err(format!(
                    "output {} has too many PEQ filters (max {} on {})",
                    out.output_index + 1,
                    profile.output_peq_bands,
                    profile.model
                ));
            }
            let bypass = matches!(filt, PeqFilter::Bypass);
            let coeff = filt.to_biquad(dsp_rate, Some(idx as u16))?;
            peqs.push(PeqUpdate { index: idx, bypass: Some(bypass), coeff: Some(coeff) });
            total_biquads += 1;
        }
        for raw in &out.raw_biquads {
            let idx = peqs.len();
            if idx >= profile.output_peq_bands {
                return Err(format!(
                    "output {} exceeds {} PEQ bands on {}",
                    out.output_index + 1,
                    profile.output_peq_bands,
                    profile.model
                ));
            }
            let mut b = raw.clone();
            b.index = Some(idx as u16);
            peqs.push(PeqUpdate { index: idx, bypass: Some(false), coeff: Some(b) });
            total_biquads += 1;
        }
        if out.bypass_unused_peq && !peqs.is_empty() {
            for idx in peqs.len()..profile.output_peq_bands {
                peqs.push(PeqUpdate { index: idx, bypass: Some(true), coeff: None });
            }
        }

        let fir = if let Some(taps) = &out.fir_taps {
            if taps.len() > profile.max_fir_taps_per_output {
                return Err(format!(
                    "output {} FIR length {} exceeds max {} taps on {}",
                    out.output_index + 1,
                    taps.len(),
                    profile.max_fir_taps_per_output,
                    profile.model
                ));
            }
            total_fir += taps.len();
            Some(avrcal_minidsp::FirUpdate {
                bypass: out.fir_bypass.or(Some(taps.is_empty())),
                coefficients: Some(taps.clone()),
            })
        } else {
            out.fir_bypass.map(|b| avrcal_minidsp::FirUpdate { bypass: Some(b), coefficients: None })
        };

        out_updates.push(OutputUpdate {
            index: out.output_index,
            gain: out.gain_db,
            mute: out.mute,
            invert: out.invert,
            delay: out.delay_ms.map(WireDuration::from_millis_f64),
            peq: peqs,
            crossover: Vec::new(),  // Never overwritten without explicit crossover editor.
            compressor: None,       // Compressors/limiters are preserved untouched.
            fir,
        });
    }

    if total_fir > profile.total_fir_taps {
        return Err(format!(
            "total FIR taps ({total_fir}) exceeds {} budget ({}) on {}",
            profile.total_fir_taps, profile.total_fir_taps, profile.model
        ));
    }

    let cfg = ConfigUpdate {
        master_status: Some(MasterStatus { preset: Some(preset), ..Default::default() }),
        inputs: Vec::new(), // Input PEQs (ezbeq) are never touched.
        outputs: out_updates,
    };
    validate_config_update(&cfg, &req.safety).map_err(|e| e.to_string())?;
    client.apply_config(req.device_index, &cfg).await.map_err(|e| e.to_string())?;

    let mut preserved = Vec::new();
    if req.safety.preserve_compressors {
        preserved.push("compressors/limiters".into());
    }
    if req.safety.preserve_crossovers {
        preserved.push("crossovers".into());
    }
    if req.safety.preserve_input_peq {
        preserved.push("input PEQ (ezbeq)".into());
    }

    Ok(MiniDspUploadResult {
        host: client.host,
        port: client.port,
        device_index: req.device_index,
        product_name: dev.summary.product_name.clone(),
        dsp_rate_hz: profile.dsp_rate_hz,
        preset,
        outputs_written: req.outputs.len(),
        biquads_written: total_biquads,
        fir_taps_written: total_fir,
        preserved,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn minidsp_upload_enforces_confirmation_and_preserves_compressors_crossovers_and_input_peq() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let posted: Arc<Mutex<Vec<serde_json::Value>>> = Arc::new(Mutex::new(Vec::new()));
        let posted_srv = posted.clone();

        tokio::spawn(async move {
            loop {
                let Ok((mut s, _)) = listener.accept().await else { break };
                let posted_srv = posted_srv.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 65536];
                    let n = s.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]).into_owned();
                    let first = req.lines().next().unwrap_or("");
                    let mut parts = first.split_whitespace();
                    let method = parts.next().unwrap_or("");
                    let path = parts.next().unwrap_or("");
                    let body = req.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("");

                    let (status, resp_body) = match (method, path) {
                        ("GET", "/devices") => (
                            "200 OK",
                            r#"[{"url":"usb:0","version":{"hw_id":10,"fw_major":1,"fw_minor":85,"dsp_version":100,"serial":909244},"product_name":"2x4HD"}]"#,
                        ),
                        ("GET", "/devices/0") => (
                            "200 OK",
                            r#"{"master":{"preset":0,"source":"Analog","volume":0.0,"mute":false},"input_levels":[-99.0,-99.0],"output_levels":[-99.0,-99.0,-99.0,-99.0]}"#,
                        ),
                        ("POST", "/devices/0/config") => {
                            posted_srv.lock().unwrap().push(serde_json::from_str(body).unwrap());
                            ("200 OK", "{}")
                        }
                        _ => ("404 Not Found", "Not Found"),
                    };
                    let resp = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{resp_body}",
                        resp_body.len()
                    );
                    let _ = s.write_all(resp.as_bytes()).await;
                });
            }
        });

        let mut req = MiniDspUploadRequest {
            host: "127.0.0.1".into(),
            port,
            device_index: 0,
            safety: MiniDspSafetyPolicy {
                target_preset: Some(3),
                confirm_overwrite_preset: false,
                ..Default::default()
            },
            outputs: vec![MiniDspOutputUpload {
                output_index: 0,
                label: Some("SW1".into()),
                gain_db: Some(-1.5),
                delay_ms: Some(4.25),
                invert: Some(true),
                mute: Some(false),
                peq_filters: vec![PeqFilter::Peaking { freq_hz: 38.0, gain_db: -5.5, q: 4.5 }],
                raw_biquads: Vec::new(),
                bypass_unused_peq: true,
                fir_taps: None,
                fir_bypass: None,
            }],
        };

        // Blocked without explicit confirmation.
        assert!(execute_minidsp_upload(req.clone()).await.is_err());
        assert!(posted.lock().unwrap().is_empty());

        // Succeeds once confirmed; synthesizes at 96 kHz and leaves compressors, crossovers, inputs untouched.
        req.safety.confirm_overwrite_preset = true;
        let res = execute_minidsp_upload(req).await.unwrap();
        assert_eq!(res.dsp_rate_hz, 96_000);
        assert_eq!(res.preset, 3);
        assert_eq!(res.biquads_written, 1);
        let payload = &posted.lock().unwrap()[0];
        assert_eq!(payload["master_status"]["preset"], 3);
        assert!(payload.get("inputs").is_none());
        assert!(payload["outputs"][0].get("compressor").is_none());
        assert!(payload["outputs"][0].get("crossover").is_none());
        assert_eq!(payload["outputs"][0]["invert"], true);
        assert_eq!(payload["outputs"][0]["peq"].as_array().unwrap().len(), 10);
    }
}
