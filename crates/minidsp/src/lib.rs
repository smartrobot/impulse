//! Pure-Rust HTTP JSON client, biquad synthesizer, safety guards, and
//! multi-device channel patchbay for `minidsp-rs` (`:5380`).

pub mod biquad;
pub mod client;
pub mod patchbay;
pub mod types;

pub use biquad::{PeqFilter, biquad_mag_db};
pub use client::{MiniDspClient, MiniDspError};
pub use patchbay::{
    MappedOutput, MatrixLink, MiniDspSafetyPolicy, MiniDspUnitConfig, RawPrepMode, SavedMiniDspUnit, SoloPlan,
    SoloTarget, build_level_check_mute_updates, build_main_pass_mute_updates, build_raw_prep_update,
    build_solo_mute_updates, build_solo_plan, build_unmute_measured_updates, normalize_source_channel, prepare_units,
    restore_units, validate_config_update,
};
pub use types::{
    Biquad, CompressorUpdate, ConfigUpdate, CrossoverUpdate, DEFAULT_PORT, DeviceProfile, DeviceStatus,
    DeviceSummary, DeviceVersion, FirUpdate, InputUpdate, MasterStatus, OutputUpdate, PeqUpdate, ProbedDevice,
    RoutingEntry, WireDuration,
};

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[test]
    fn biquad_minidsp_sign_convention_matches_target_gain_at_96k_and_48k() {
        for rate in [48_000.0, 96_000.0] {
            let cut = PeqFilter::Peaking { freq_hz: 42.0, gain_db: -6.0, q: 4.0 }.to_biquad(rate, Some(0)).unwrap();
            assert!((biquad_mag_db(&cut, 42.0, rate) - (-6.0)).abs() < 0.05);
            assert!(biquad_mag_db(&cut, 2000.0, rate).abs() < 0.05);
            // MiniDSP convention: a1 is positive (~ +1.99) for low-frequency peaking filters.
            assert!(cut.a1 > 1.5, "expected MiniDSP-negated positive a1, got {}", cut.a1);

            let hpf = PeqFilter::HighPass { freq_hz: 20.0, q: std::f64::consts::FRAC_1_SQRT_2 }
                .to_biquad(rate, Some(1))
                .unwrap();
            assert!((biquad_mag_db(&hpf, 20.0, rate) - (-3.01)).abs() < 0.1);
            assert!(biquad_mag_db(&hpf, 200.0, rate).abs() < 0.1);
        }
    }

    #[test]
    fn safety_policy_blocks_compressor_crossover_and_input_peq_writes_by_default() {
        let policy = MiniDspSafetyPolicy::default();

        let bad_in = ConfigUpdate {
            inputs: vec![InputUpdate { index: 0, peq: vec![PeqUpdate { index: 0, bypass: Some(true), coeff: None }], ..Default::default() }],
            ..Default::default()
        };
        assert!(matches!(validate_config_update(&bad_in, &policy), Err(MiniDspError::SafetyBlocked(_))));

        let bad_comp = ConfigUpdate {
            outputs: vec![OutputUpdate { index: 0, compressor: Some(CompressorUpdate { bypass: Some(true), ..Default::default() }), ..Default::default() }],
            ..Default::default()
        };
        assert!(matches!(validate_config_update(&bad_comp, &policy), Err(MiniDspError::SafetyBlocked(_))));

        let bad_xover = ConfigUpdate {
            outputs: vec![OutputUpdate { index: 0, crossover: vec![CrossoverUpdate { index: 0, bypass: Some(true), coeff: vec![] }], ..Default::default() }],
            ..Default::default()
        };
        assert!(matches!(validate_config_update(&bad_xover, &policy), Err(MiniDspError::SafetyBlocked(_))));

        // Output PEQ + delay + gain + invert are allowed cleanly.
        let ok_out = ConfigUpdate {
            outputs: vec![OutputUpdate {
                index: 0,
                gain: Some(-2.5),
                delay: Some(WireDuration::from_millis_f64(3.25)),
                invert: Some(true),
                peq: vec![PeqUpdate { index: 0, bypass: Some(false), coeff: Some(Biquad::bypass(Some(0))) }],
                ..Default::default()
            }],
            ..Default::default()
        };
        assert!(validate_config_update(&ok_out, &policy).is_ok());
    }

    #[test]
    fn dedicated_preset_raw_prep_requires_explicit_slot_and_confirmation_and_keeps_compressors() {
        let mut unit = MiniDspUnitConfig {
            id: "subs-1".into(),
            name: "Subwoofer 2x4HD".into(),
            host: "192.168.1.100".into(),
            port: DEFAULT_PORT,
            device_index: 0,
            output_peq_bands: 10,
            master_volume_db: Some(-16.0),
            safety: MiniDspSafetyPolicy {
                target_preset: Some(3),
                confirm_overwrite_preset: false,
                raw_prep_mode: RawPrepMode::PrepareDedicatedPreset,
                ..Default::default()
            },
            input_channels: vec![Some("SW1".into()), None],
            routing: vec![
                MatrixLink { input_index: 0, output_index: 0, enabled: true, gain_db: 0.0 },
                MatrixLink { input_index: 0, output_index: 1, enabled: true, gain_db: 0.0 },
                MatrixLink { input_index: 0, output_index: 2, enabled: false, gain_db: 0.0 },
                MatrixLink { input_index: 1, output_index: 0, enabled: false, gain_db: 0.0 },
            ],
            outputs: vec![
                MappedOutput { output_index: 0, label: "SW1".into(), source_channel: "LFE".into(), input_index: Some(0), gain_db: -16.0, measure: true, protected: true },
                MappedOutput { output_index: 1, label: "SW2".into(), source_channel: "LFE".into(), input_index: Some(0), gain_db: -16.0, measure: true, protected: true },
                MappedOutput { output_index: 2, label: "Shaker".into(), source_channel: "LFE".into(), input_index: Some(0), gain_db: 0.0, measure: false, protected: true },
            ],
        };

        // Refused without explicit overwrite confirmation.
        assert!(matches!(build_raw_prep_update(&unit), Err(MiniDspError::SafetyBlocked(_))));

        // Allowed once confirmed; preserves compressors & crossovers & input PEQs, mutes unmeasured shaker.
        unit.safety.confirm_overwrite_preset = true;
        let prep = build_raw_prep_update(&unit).unwrap().unwrap();
        assert_eq!(prep.master_status.as_ref().and_then(|m| m.preset), Some(3));
        assert_eq!(prep.master_status.as_ref().and_then(|m| m.volume), Some(-16.0));
        assert!(prep.inputs.iter().all(|i| i.peq.is_empty()));
        assert!(prep.outputs.iter().all(|o| o.compressor.is_none()));
        assert!(prep.outputs.iter().all(|o| o.crossover.is_empty()));
        let shaker = prep.outputs.iter().find(|o| o.index == 2).unwrap();
        assert_eq!(shaker.mute, Some(true));
        assert!(shaker.peq.is_empty());
        // Full N×M matrix writes both enabled and explicitly muted crosspoints.
        let in0 = prep.inputs.iter().find(|i| i.index == 0).unwrap();
        assert_eq!(in0.routing.len(), 3);
        assert_eq!(in0.routing.iter().find(|r| r.index == 2).unwrap().mute, Some(true));
        let in1 = prep.inputs.iter().find(|i| i.index == 1).unwrap();
        assert_eq!(in1.routing[0].mute, Some(true));

        // When initial raw measurement explicitly bypasses input PEQ, crossovers, and compressors:
        unit.safety.preserve_input_peq = false;
        unit.safety.preserve_crossovers = false;
        unit.safety.preserve_compressors = false;
        let raw_prep = build_raw_prep_update(&unit).unwrap().unwrap();
        assert!(raw_prep.inputs.iter().all(|i| i.peq.len() == 10 && i.peq.iter().all(|b| b.bypass == Some(true))));
        let sw1 = raw_prep.outputs.iter().find(|o| o.index == 0).unwrap();
        assert_eq!(sw1.gain, Some(-16.0));
        assert_eq!(sw1.compressor.as_ref().and_then(|c| c.bypass), Some(true));
        assert_eq!(sw1.crossover.len(), 2);
        assert!(sw1.crossover.iter().all(|c| c.bypass == Some(true)));
        // Unmeasured shaker output still untouched except mute.
        let shaker2 = raw_prep.outputs.iter().find(|o| o.index == 2).unwrap();
        assert_eq!(shaker2.mute, Some(true));
        assert!(shaker2.compressor.is_none());
        assert!(shaker2.crossover.is_empty());
    }

    #[test]
    fn solo_plan_spans_multiple_minidsp_units_and_mutes_siblings_and_shakers() {
        let unit_a = MiniDspUnitConfig {
            id: "dsp-a".into(),
            name: "Subs Front".into(),
            host: "192.168.1.100".into(),
            port: 5380,
            device_index: 0,
            output_peq_bands: 10,
            master_volume_db: None,
            safety: MiniDspSafetyPolicy::default(),
            input_channels: vec![Some("SW1".into()), None],
            routing: Vec::new(),
            outputs: vec![
                MappedOutput { output_index: 0, label: "SW1".into(), source_channel: "LFE".into(), input_index: Some(0), gain_db: 0.0, measure: true, protected: true },
                MappedOutput { output_index: 1, label: "SW2".into(), source_channel: "LFE".into(), input_index: Some(0), gain_db: 0.0, measure: true, protected: true },
                MappedOutput { output_index: 2, label: "HoverBOSS".into(), source_channel: "LFE".into(), input_index: Some(0), gain_db: 0.0, measure: false, protected: true },
            ],
        };
        let unit_b = MiniDspUnitConfig {
            id: "dsp-b".into(),
            name: "Subs Rear + Mains".into(),
            host: "192.168.1.170".into(),
            port: 5380,
            device_index: 0,
            output_peq_bands: 10,
            master_volume_db: None,
            safety: MiniDspSafetyPolicy::default(),
            input_channels: vec![Some("SW1".into()), None],
            routing: Vec::new(),
            outputs: vec![
                MappedOutput { output_index: 0, label: "SW3".into(), source_channel: "SW1".into(), input_index: Some(0), gain_db: 0.0, measure: true, protected: true },
                MappedOutput { output_index: 1, label: "FL".into(), source_channel: "FL".into(), input_index: Some(1), gain_db: 0.0, measure: true, protected: true },
            ],
        };

        let units = vec![unit_a, unit_b];
        let plan = build_solo_plan(&units);
        assert_eq!(plan.soloed_source_channels, vec!["SW1"]);
        let labels: Vec<&str> = plan.solo_targets.iter().map(|t| t.label.as_str()).collect();
        assert_eq!(labels, vec!["SW1", "SW2", "SW3"]);

        // Soloing SW3 on unit_b mutes SW1, SW2, HoverBOSS on unit_a while leaving FL untouched.
        let sw3 = &plan.solo_targets[2];
        let mutes = build_solo_mute_updates(&units, sw3);
        let a_upd = &mutes.iter().find(|(id, _)| id == "dsp-a").unwrap().1;
        assert!(a_upd.outputs.iter().all(|o| o.mute == Some(true)));
        let b_upd = &mutes.iter().find(|(id, _)| id == "dsp-b").unwrap().1;
        assert_eq!(b_upd.outputs.len(), 1);
        assert_eq!(b_upd.outputs[0].index, 0);
        assert_eq!(b_upd.outputs[0].mute, Some(false));

        // Level-check mutes silence shakers while leaving measured outputs active.
        let lvl = build_level_check_mute_updates(&units);
        let a_lvl = &lvl.iter().find(|(id, _)| id == "dsp-a").unwrap().1;
        assert_eq!(a_lvl.outputs[0].mute, Some(false));
        assert_eq!(a_lvl.outputs[1].mute, Some(false));
        assert_eq!(a_lvl.outputs[2].mute, Some(true));

        // Unmute-measured never touches unmeasured outputs (shakers / unused).
        let unm = build_unmute_measured_updates(&units);
        let a_unm = &unm.iter().find(|(id, _)| id == "dsp-a").unwrap().1;
        assert_eq!(a_unm.outputs.iter().map(|o| o.index).collect::<Vec<_>>(), vec![0, 1]);
        assert!(a_unm.outputs.iter().all(|o| o.mute == Some(false)));
    }

    #[tokio::test]
    async fn restore_units_preserves_everyday_preset_mutes_when_returning_from_spare_preset() {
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
                    let body = req.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("");
                    if let Ok(val) = serde_json::from_str::<serde_json::Value>(body) {
                        posted_srv.lock().unwrap().push(val);
                    }
                    let resp = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}";
                    let _ = s.write_all(resp.as_bytes()).await;
                });
            }
        });

        let spare_unit = MiniDspUnitConfig {
            id: "u1".into(),
            name: "2x4HD #1".into(),
            host: "127.0.0.1".into(),
            port,
            device_index: 0,
            output_peq_bands: 10,
            master_volume_db: Some(-10.0),
            safety: MiniDspSafetyPolicy {
                target_preset: Some(3),
                confirm_overwrite_preset: true,
                raw_prep_mode: RawPrepMode::PrepareDedicatedPreset,
                ..Default::default()
            },
            input_channels: vec![Some("SW1".into()), None],
            routing: Vec::new(),
            outputs: vec![
                MappedOutput { output_index: 0, label: "SW1".into(), source_channel: "SW1".into(), input_index: Some(0), gain_db: 0.0, measure: true, protected: true },
                MappedOutput { output_index: 2, label: "Shaker".into(), source_channel: "SW1".into(), input_index: Some(0), gain_db: 0.0, measure: false, protected: true },
            ],
        };
        restore_units(&[SavedMiniDspUnit { unit: spare_unit, original_preset: Some(0), original_volume: Some(-16.0) }])
            .await
            .unwrap();

        let same_preset_unit = MiniDspUnitConfig {
            id: "u2".into(),
            name: "2x4HD #2".into(),
            host: "127.0.0.1".into(),
            port,
            device_index: 0,
            output_peq_bands: 10,
            master_volume_db: None,
            safety: MiniDspSafetyPolicy {
                target_preset: None,
                raw_prep_mode: RawPrepMode::MuteSoloOnly,
                ..Default::default()
            },
            input_channels: vec![Some("SW1".into()), None],
            routing: Vec::new(),
            outputs: vec![
                MappedOutput { output_index: 0, label: "SW1".into(), source_channel: "SW1".into(), input_index: Some(0), gain_db: 0.0, measure: true, protected: true },
                MappedOutput { output_index: 2, label: "Shaker".into(), source_channel: "SW1".into(), input_index: Some(0), gain_db: 0.0, measure: false, protected: true },
            ],
        };
        restore_units(&[SavedMiniDspUnit { unit: same_preset_unit, original_preset: Some(0), original_volume: Some(-16.0) }])
            .await
            .unwrap();

        let log = posted.lock().unwrap();
        assert_eq!(log.len(), 2);
        // Spare preset restore switches back to Preset 1 + original master volume without overwriting outputs.
        assert_eq!(log[0]["master_status"]["preset"], 0);
        assert_eq!(log[0]["master_status"]["volume"], -16.0);
        assert!(log[0].get("outputs").is_none());
        // Same-preset restore unmutes only measured output 0, leaving shaker output 2 untouched.
        let outs = log[1]["outputs"].as_array().unwrap();
        assert_eq!(outs.len(), 1);
        assert_eq!(outs[0]["index"], 0);
        assert_eq!(outs[0]["mute"], false);
    }

    #[tokio::test]
    async fn client_probes_multiple_devices_and_applies_config_against_mock_server() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let posted: Arc<Mutex<Vec<(String, serde_json::Value)>>> = Arc::new(Mutex::new(Vec::new()));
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
                            r#"[
                                {"url":"usb:0","version":{"hw_id":10,"fw_major":1,"fw_minor":85,"dsp_version":100,"serial":111},"product_name":"2x4HD"},
                                {"url":"usb:1","version":{"hw_id":10,"fw_major":1,"fw_minor":85,"dsp_version":100,"serial":222},"product_name":"Flex Eight"}
                            ]"#,
                        ),
                        ("GET", "/devices/0") => (
                            "200 OK",
                            r#"{"master":{"preset":0,"source":"Analog","volume":0.0,"mute":false},"input_levels":[-90.0,-90.0],"output_levels":[-90.0,-90.0,-90.0,-90.0]}"#,
                        ),
                        ("GET", "/devices/1") => (
                            "200 OK",
                            r#"{"master":{"preset":2,"source":"Toslink","volume":-10.0,"mute":false},"input_levels":[-80.0,-80.0],"output_levels":[-80.0,-80.0,-80.0,-80.0,-80.0,-80.0,-80.0,-80.0]}"#,
                        ),
                        ("POST", p) if p.ends_with("/config") => {
                            let val: serde_json::Value = serde_json::from_str(body).unwrap();
                            posted_srv.lock().unwrap().push((p.to_string(), val));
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

        let client = MiniDspClient::new("127.0.0.1", port);
        let probed = client.probe_all().await.unwrap();
        assert_eq!(probed.len(), 2);
        assert_eq!(probed[0].profile.outputs, 4);
        assert_eq!(probed[0].profile.dsp_rate_hz, 96_000);
        assert_eq!(probed[1].profile.outputs, 8);
        assert_eq!(probed[1].status.master.preset, Some(2));

        let cfg = ConfigUpdate {
            outputs: vec![OutputUpdate { index: 1, mute: Some(true), ..Default::default() }],
            ..Default::default()
        };
        client.apply_config(0, &cfg).await.unwrap();
        let log = posted.lock().unwrap();
        assert_eq!(log.len(), 1);
        assert_eq!(log[0].0, "/devices/0/config");
        assert_eq!(log[0].1["outputs"][0]["mute"], true);
    }

    /// Optional read-only probe against a real `minidsp-rs` server when `MINIDSP_LIVE_HOST` is set.
    #[tokio::test]
    async fn optional_live_readonly_probe() {
        let Ok(host) = std::env::var("MINIDSP_LIVE_HOST") else { return };
        let port = std::env::var("MINIDSP_LIVE_PORT")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(DEFAULT_PORT);
        let client = MiniDspClient::new(host, port);
        let devices = client.probe_all().await.expect("live minidsp-rs read-only probe");
        assert!(!devices.is_empty(), "expected at least one MiniDSP device");
        for d in &devices {
            println!(
                "LIVE MiniDSP #{}: {} serial={} dsp={}Hz preset={:?} source={:?} in={} out={}",
                d.device_index,
                d.summary.product_name,
                d.summary.version.serial,
                d.profile.dsp_rate_hz,
                d.status.master.preset,
                d.status.master.source,
                d.profile.inputs,
                d.profile.outputs,
            );
        }
    }
}
