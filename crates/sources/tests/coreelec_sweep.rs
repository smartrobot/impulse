//! End-to-end tests for the CoreELEC / Kodi post-EQ verification source:
//! WAV header & channel placement, embedded HTTP server (HEAD / Range / GET),
//! Kodi JSON-RPC client (ping, open, progress, cancel/stop, Basic auth), and
//! full deconvolution + MeasurementSet recovery through a synthetic room.

use avrcal_capture::{Backend, Block, CaptureError, Recorder, StreamInfo};
use avrcal_measurement_dsp::SweepInfo;
use avrcal_sources::coreelec_sweep::discovery::{Accumulator, SERVICE_HTTP, SERVICE_TCP, encode_query};
use avrcal_sources::coreelec_sweep::kodi::{KodiClient, KodiConfig};
use avrcal_sources::coreelec_sweep::wav::{Layout, SAMPLE_RATE, build_level_probe_wav, build_sweep_wav_with_silence};
use avrcal_sources::coreelec_sweep::{PlaybackTimings, finish_position, run_playback};
use avrcal_sources::receiver_sweep::capture_folder::{CaptureMeta, build_measurement_set};
use avrcal_sources::Event;
use serde_json::{Value, json};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::watch;

fn decode_i24_le(b: &[u8]) -> f64 {
    let raw = (b[0] as i32) | ((b[1] as i32) << 8) | ((b[2] as i32) << 16);
    let signed = if raw & 0x0080_0000 != 0 { raw | !0x00FF_FFFF } else { raw };
    signed as f64 / 8_388_607.0
}

#[test]
fn wav_extensible_header_and_channel_placement() {
    let sweep = SweepInfo { samplerate: 48_000.0, start_freq: 20.0, end_freq: 20_000.0, length: 4800, silence: 1200 };
    let lead = 480;
    let tail = 480;

    for (layout, exp_ch, exp_mask) in [
        (Layout::Stereo, 2u16, 0x0000_0003u32),
        (Layout::Surround51, 6u16, 0x0000_060Fu32),
        (Layout::Surround71, 8u16, 0x0000_063Fu32),
    ] {
        let plan = build_sweep_wav_with_silence(layout, sweep.clone(), -12.0, -10.0, lead, tail).unwrap();
        let b = &plan.wav_bytes;
        assert_eq!(&b[0..4], b"RIFF");
        assert_eq!(&b[8..12], b"WAVE");
        assert_eq!(&b[12..16], b"fmt ");
        assert_eq!(u32::from_le_bytes(b[16..20].try_into().unwrap()), 40);
        assert_eq!(u16::from_le_bytes(b[20..22].try_into().unwrap()), 0xFFFE);
        assert_eq!(u16::from_le_bytes(b[22..24].try_into().unwrap()), exp_ch);
        assert_eq!(u32::from_le_bytes(b[24..28].try_into().unwrap()), SAMPLE_RATE);
        assert_eq!(u16::from_le_bytes(b[34..36].try_into().unwrap()), 24);
        assert_eq!(u16::from_le_bytes(b[36..38].try_into().unwrap()), 22);
        assert_eq!(u16::from_le_bytes(b[38..40].try_into().unwrap()), 24);
        assert_eq!(u32::from_le_bytes(b[40..44].try_into().unwrap()), exp_mask);
        assert_eq!(&b[60..64], b"data");
        let data_size = u32::from_le_bytes(b[64..68].try_into().unwrap()) as usize;
        assert_eq!(b.len(), 68 + data_size);

        // Verify per-slot channel isolation, gain, and final FL repeat.
        let pcm = &b[68..];
        let n_ch = exp_ch as usize;
        let stride = (sweep.length + sweep.silence) as usize;
        let spk = layout.speakers();
        let expected_slots: Vec<(usize, f64)> = spk
            .iter()
            .map(|&(ch, _, is_lfe)| (ch, if is_lfe { -22.0 } else { -12.0 }))
            .chain(std::iter::once((0usize, -12.0)))
            .collect();

        for (slot_idx, &(active_ch, exp_db)) in expected_slots.iter().enumerate() {
            let start = lead + slot_idx * stride;
            let end = start + sweep.length as usize;
            let mut peaks = vec![0.0f64; n_ch];
            for f in start..end {
                for ch in 0..n_ch {
                    let off = (f * n_ch + ch) * 3;
                    peaks[ch] = peaks[ch].max(decode_i24_le(&pcm[off..off + 3]).abs());
                }
            }
            for ch in 0..n_ch {
                if ch == active_ch {
                    let db = 20.0 * peaks[ch].log10();
                    assert!(
                        (db - exp_db).abs() < 0.1,
                        "layout={layout:?} slot={slot_idx} ch={ch}: got {db:.2} dBFS, expected {exp_db:.2}"
                    );
                } else {
                    assert_eq!(peaks[ch], 0.0, "layout={layout:?} slot={slot_idx} inactive ch={ch} leaked");
                }
            }
        }
    }
}

/// Synthetic microphone backend that streams pre-rendered room audio once a
/// trigger flag is set, and outputs quiet noise before and after.
struct SyntheticMic {
    triggered: Arc<AtomicBool>,
    playback_audio: Arc<Mutex<Option<Vec<f32>>>>,
    play_pos: usize,
    frame_idx: u64,
    rng: u64,
}

impl SyntheticMic {
    fn next_noise(&mut self) -> f32 {
        // Simple LCG for deterministic low-level floor (~ -96 dBFS)
        self.rng = self.rng.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        let u = ((self.rng >> 33) as f32 / (u32::MAX as f32)) - 0.5;
        u * 3e-5
    }
}

impl Backend for SyntheticMic {
    fn describe(&self) -> StreamInfo {
        StreamInfo {
            device: "Synthetic UMIK-1".into(),
            rate: SAMPLE_RATE,
            device_channels: 1,
            channel: 1,
            sample_format: "f32".into(),
            exclusive: true,
        }
    }

    fn next_block(&mut self, _timeout: Duration) -> Result<Option<Block>, CaptureError> {
        // Pace at 240 frames (5 ms) per block, fast enough for real-time test
        std::thread::sleep(Duration::from_millis(5));
        let n = 240usize;
        let mut samples = Vec::with_capacity(n);
        let playing = self.triggered.load(Ordering::SeqCst);
        let audio_guard = if playing { self.playback_audio.lock().unwrap().clone() } else { None };
        for _ in 0..n {
            let mut s = self.next_noise();
            if let Some(ref buf) = audio_guard
                && self.play_pos < buf.len()
            {
                s += buf[self.play_pos];
                self.play_pos += 1;
            }
            samples.push(s);
        }
        let idx = self.frame_idx;
        self.frame_idx += n as u64;
        Ok(Some(Block {
            samples,
            device_index: Some(idx),
            device_timestamp_100ns: None,
            discontinuity: false,
        }))
    }
}

/// Mix a 6-channel 24-bit WAV through distinct per-channel acoustic delays and
/// gains into a mono mic signal.
fn render_room_51(wav: &[u8], delays: [usize; 6], gains: [f64; 6]) -> Vec<f32> {
    let pcm = &wav[68..];
    let frames = pcm.len() / (6 * 3);
    let max_d = delays.iter().copied().max().unwrap_or(0);
    let mut out = vec![0.0f32; frames + max_d];
    for f in 0..frames {
        for ch in 0..6 {
            let off = (f * 6 + ch) * 3;
            let s = decode_i24_le(&pcm[off..off + 3]);
            out[f + delays[ch]] += (s * gains[ch]) as f32;
        }
    }
    out
}

async fn http_fetch(url: &str, method: &str, range: Option<&str>) -> (u16, String, Vec<u8>) {
    let rest = url.strip_prefix("http://").unwrap();
    let (host_port, path) = rest.split_once('/').unwrap();
    let mut stream = tokio::net::TcpStream::connect(host_port).await.unwrap();
    let mut req = format!("{method} /{path} HTTP/1.1\r\nHost: {host_port}\r\nConnection: close\r\n");
    if let Some(r) = range {
        req.push_str(&format!("Range: {r}\r\n"));
    }
    req.push_str("\r\n");
    stream.write_all(req.as_bytes()).await.unwrap();
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.unwrap();
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let head = String::from_utf8_lossy(&raw[..split]).into_owned();
    let status: u16 = head.lines().next().unwrap().split_whitespace().nth(1).unwrap().parse().unwrap();
    (status, head, raw[split + 4..].to_vec())
}

#[tokio::test]
async fn fake_kodi_full_roundtrip_and_ir_recovery() {
    // Use a fast 1.0 s sweep + 0.5 s gap so the full 7-slot real-time synthetic
    // recording completes in ~11 s while still exercising real deconvolution,
    // clock-drift lock, and MeasurementSet construction.
    let sweep = SweepInfo {
        samplerate: 48_000.0,
        start_freq: 20.0,
        end_freq: 20_000.0,
        length: 24_000, // 0.5 s
        silence: 12_000, // 0.25 s
    };
    let lead = 12_000; // 0.25 s
    let tail = 12_000; // 0.25 s
    let plan = build_sweep_wav_with_silence(Layout::Surround51, sweep, -12.0, -10.0, lead, tail).unwrap();
    let expected_wav = Arc::new(plan.wav_bytes.clone());

    // Distinct delays (in samples) and gains per WAV channel:
    // ch 0=FL, 1=FR, 2=FC, 3=LFE, 4=SL, 5=SR
    let delays = [48usize, 60, 72, 96, 84, 66];
    let gains = [0.6f64, 0.5, 0.55, 0.8, 0.45, 0.4];

    let triggered = Arc::new(AtomicBool::new(false));
    let playback_audio: Arc<Mutex<Option<Vec<f32>>>> = Arc::new(Mutex::new(None));
    let playing = Arc::new(AtomicBool::new(false));
    let poll_count = Arc::new(AtomicUsize::new(0));
    let verified_http = Arc::new(AtomicBool::new(false));

    // Spawn fake Kodi JSON-RPC server
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let kodi_port = listener.local_addr().unwrap().port();
    let expected_wav_srv = Arc::clone(&expected_wav);
    let triggered_srv = Arc::clone(&triggered);
    let audio_srv = Arc::clone(&playback_audio);
    let playing_srv = Arc::clone(&playing);
    let poll_srv = Arc::clone(&poll_count);
    let verified_srv = Arc::clone(&verified_http);
    let dur_s = plan.duration_seconds();

    let server_task = tokio::spawn(async move {
        while let Ok((mut s, _)) = listener.accept().await {
            let expected_wav = Arc::clone(&expected_wav_srv);
            let triggered = Arc::clone(&triggered_srv);
            let audio = Arc::clone(&audio_srv);
            let playing = Arc::clone(&playing_srv);
            let polls = Arc::clone(&poll_srv);
            let verified = Arc::clone(&verified_srv);

            tokio::spawn(async move {
                let mut buf = vec![0u8; 8192];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let body = req.split("\r\n\r\n").nth(1).unwrap_or("");
                let rpc: Value = serde_json::from_str(body).unwrap_or(Value::Null);
                let method = rpc["method"].as_str().unwrap_or("");

                let result = match method {
                    "JSONRPC.Ping" => json!("pong"),
                    "Application.GetProperties" => json!({"name": "Kodi", "version": {"major": 21, "minor": 1}}),
                    "Player.Open" => {
                        let url = rpc["params"]["item"]["file"].as_str().unwrap().to_string();
                        playing.store(true, Ordering::SeqCst);
                        // Fetch WAV over HTTP from WavServer just like FFmpeg/Kodi:
                        // 1. HEAD probe
                        let (st, head, body_head) = http_fetch(&url, "HEAD", None).await;
                        assert_eq!(st, 200);
                        assert!(head.contains("Accept-Ranges: bytes"));
                        assert!(body_head.is_empty());
                        // 2. Range probe of the 68-byte header
                        let (st, head, hdr) = http_fetch(&url, "GET", Some("bytes=0-67")).await;
                        assert_eq!(st, 206);
                        assert!(head.contains("Content-Range: bytes 0-67/"));
                        assert_eq!(hdr, &expected_wav[..68]);
                        // 3. Full GET
                        let (st, _, full) = http_fetch(&url, "GET", None).await;
                        assert_eq!(st, 200);
                        assert_eq!(full.len(), expected_wav.len());
                        assert_eq!(full, *expected_wav);
                        verified.store(true, Ordering::SeqCst);

                        // Feed synthetic room audio into the mic and stop after duration
                        let mono = render_room_51(&full, delays, gains);
                        *audio.lock().unwrap() = Some(mono);
                        triggered.store(true, Ordering::SeqCst);
                        let playing_done = Arc::clone(&playing);
                        tokio::spawn(async move {
                            tokio::time::sleep(Duration::from_secs_f64(dur_s + 0.15)).await;
                            playing_done.store(false, Ordering::SeqCst);
                        });
                        json!("OK")
                    }
                    "Player.GetActivePlayers" => {
                        if playing.load(Ordering::SeqCst) {
                            json!([{"playerid": 0, "type": "audio"}])
                        } else {
                            json!([])
                        }
                    }
                    "Player.GetProperties" => {
                        let k = polls.fetch_add(1, Ordering::SeqCst) as f64;
                        let sec = (k * 0.25).min(dur_s);
                        json!({
                            "time": {"hours": 0, "minutes": 0, "seconds": sec.floor() as i64, "milliseconds": ((sec.fract()) * 1000.0) as i64},
                            "totaltime": {"hours": 0, "minutes": 0, "seconds": dur_s.floor() as i64, "milliseconds": 0},
                            "speed": 1
                        })
                    }
                    "Player.Stop" => {
                        playing.store(false, Ordering::SeqCst);
                        json!("OK")
                    }
                    _ => json!({}),
                };

                let resp_body = serde_json::to_vec(&json!({"jsonrpc": "2.0", "id": 1, "result": result})).unwrap();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    resp_body.len()
                );
                let _ = s.write_all(resp.as_bytes()).await;
                let _ = s.write_all(&resp_body).await;
            });
        }
    });

    let kodi = KodiClient::new(KodiConfig::new("127.0.0.1", kodi_port));
    assert_eq!(kodi.ping().await.unwrap(), "pong");
    assert_eq!(kodi.application_info().await.unwrap(), "Kodi 21.1");

    let t_mic = Arc::clone(&triggered);
    let a_mic = Arc::clone(&playback_audio);
    let recorder = Recorder::start_with(move || {
        Ok(Box::new(SyntheticMic {
            triggered: t_mic,
            playback_audio: a_mic,
            play_pos: 0,
            frame_idx: 0,
            rng: 0x1234_5678,
        }))
    })
    .unwrap();

    let timings = PlaybackTimings {
        pre_roll: Duration::from_millis(150),
        tail: Duration::from_millis(350),
        start_timeout: Duration::from_secs(5),
        poll_interval: Duration::from_millis(100),
        extra_deadline: Duration::from_secs(10),
    };
    let (_cancel_tx, cancel_rx) = watch::channel(false);
    let mut events = Vec::new();
    let (outcome, log) = run_playback(&kodi, &plan, &recorder, &timings, None, &mut |e| events.push(e), cancel_rx).await;
    let recording = recorder.stop();
    server_task.abort();

    assert!(verified_http.load(Ordering::SeqCst), "HEAD + Range + GET verification ran");
    assert_eq!(outcome.status, "captured", "outcome error: {:?}", outcome.error);
    assert_eq!(outcome.receiver_restored, None);
    assert!(events.iter().any(|e| matches!(e, Event::Progress { .. })), "progress events emitted");

    let folder = std::env::temp_dir().join(format!("avrcal-coreelec-test-{}/pos0", std::process::id()));
    let _ = std::fs::remove_dir_all(folder.parent().unwrap());
    let meta = CaptureMeta {
        host: format!("127.0.0.1:{kodi_port}"),
        dirac_address: String::new(),
        name: Some("Kodi 21.1".into()),
        model: Some("CoreELEC post-EQ Surround51".into()),
        level_db: -12.0,
        tool: "test".into(),
    };
    let (report, analysis) = finish_position(0, &folder, &meta, &outcome, &log, &recording);
    assert_eq!(report.failed, None, "analysis failed: {:?}", report.failed);
    let ids: Vec<&str> = report.channels.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(ids, vec!["FL", "C", "FR", "SRA", "SLA", "SW1"]);

    let analysis = analysis.expect("analysis report present");
    // Verify relative arrival delays and recovered gains (including -10 dB LFE compensation!).
    // Emission order in 5.1: FL (ch0), C (ch2), FR (ch1), SRA (ch5), SLA (ch4), SW1 (ch3)
    let expected_wav_ch = [0usize, 2, 1, 5, 4, 3];
    let fl_peak_idx = analysis.impulse_responses[0]
        .samples
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.abs().partial_cmp(&b.1.abs()).unwrap())
        .unwrap()
        .0 as isize;
    for (slot, &ch) in expected_wav_ch.iter().enumerate() {
        let ir = &analysis.impulse_responses[slot];
        let (peak_idx, peak_val) = ir
            .samples
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.abs().partial_cmp(&b.1.abs()).unwrap())
            .unwrap();
        let rel_samples = peak_idx as isize - fl_peak_idx;
        let expected_rel = delays[ch] as isize - delays[0] as isize;
        assert!(
            (rel_samples - expected_rel).abs() <= 1,
            "slot {slot} ({}): rel delay {rel_samples}, expected {expected_rel}",
            ir.name
        );
        // Peak should match the channel's true room gain (since stimulus_gains_db compensated -12/-22 dBFS!)
        assert!(
            ((*peak_val as f64) - gains[ch]).abs() < 0.08,
            "slot {slot} ({}): recovered peak {:.3}, expected {:.3}",
            ir.name,
            peak_val,
            gains[ch]
        );
    }

    let set = build_measurement_set(&[(0, &analysis)], None, 8192, json!({"source": "coreelec_post_eq"})).unwrap();
    set.validate().unwrap();
    assert_eq!(set.responses.len(), 6);
    let _ = std::fs::remove_dir_all(folder.parent().unwrap());
}

#[tokio::test]
async fn cancel_stops_kodi_player_and_auth_is_checked() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let stopped = Arc::new(AtomicBool::new(false));
    let stopped_srv = Arc::clone(&stopped);

    let task = tokio::spawn(async move {
        while let Ok((mut s, _)) = listener.accept().await {
            let stopped = Arc::clone(&stopped_srv);
            tokio::spawn(async move {
                let mut buf = vec![0u8; 4096];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                if !req.contains("Authorization: Basic a29kaTpzZWNyZXQ=") {
                    let resp = "HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                    let _ = s.write_all(resp.as_bytes()).await;
                    return;
                }
                let body = req.split("\r\n\r\n").nth(1).unwrap_or("");
                let rpc: Value = serde_json::from_str(body).unwrap_or(Value::Null);
                let res = match rpc["method"].as_str().unwrap_or("") {
                    "JSONRPC.Ping" => json!("pong"),
                    "Player.Open" => json!("OK"),
                    "Player.GetActivePlayers" => json!([{"playerid": 0, "type": "audio"}]),
                    "Player.GetProperties" => json!({"time": {"hours": 0, "minutes": 0, "seconds": 1, "milliseconds": 0}, "totaltime": {"hours": 0, "minutes": 0, "seconds": 10, "milliseconds": 0}, "speed": 1}),
                    "Player.Stop" => {
                        stopped.store(true, Ordering::SeqCst);
                        json!("OK")
                    }
                    _ => json!({}),
                };
                let b = serde_json::to_vec(&json!({"jsonrpc": "2.0", "id": 1, "result": res})).unwrap();
                let hdr = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", b.len());
                let _ = s.write_all(hdr.as_bytes()).await;
                let _ = s.write_all(&b).await;
            });
        }
    });

    // Missing credentials -> 401
    let bad = KodiClient::new(KodiConfig::new("127.0.0.1", port));
    let err = bad.ping().await.unwrap_err().to_string();
    assert!(err.contains("401"), "{err}");

    // Valid credentials ("kodi:secret") -> pong
    let kodi = KodiClient::new(KodiConfig {
        host: "127.0.0.1".into(),
        port,
        username: Some("kodi".into()),
        password: Some("secret".into()),
    });
    assert_eq!(kodi.ping().await.unwrap(), "pong");

    let sweep = SweepInfo { samplerate: 48_000.0, start_freq: 20.0, end_freq: 20_000.0, length: 24_000, silence: 12_000 };
    let plan = build_sweep_wav_with_silence(Layout::Stereo, sweep, -12.0, -10.0, 4800, 4800).unwrap();
    let recorder = Recorder::start_with(|| {
        Ok(Box::new(SyntheticMic {
            triggered: Arc::new(AtomicBool::new(false)),
            playback_audio: Arc::new(Mutex::new(None)),
            play_pos: 0,
            frame_idx: 0,
            rng: 1,
        }))
    })
    .unwrap();

    let (cancel_tx, cancel_rx) = watch::channel(false);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(250)).await;
        let _ = cancel_tx.send(true);
    });
    let timings = PlaybackTimings {
        pre_roll: Duration::from_millis(50),
        tail: Duration::from_millis(50),
        start_timeout: Duration::from_secs(5),
        poll_interval: Duration::from_millis(50),
        extra_deadline: Duration::from_secs(5),
    };
    let (outcome, _log) = run_playback(&kodi, &plan, &recorder, &timings, None, &mut |_| {}, cancel_rx).await;
    let _ = recorder.stop();
    task.abort();

    assert_eq!(outcome.status, "cancelled");
    assert!(stopped.load(Ordering::SeqCst), "Player.Stop was sent on cancel");
}

fn push_dns_name(name: &str, out: &mut Vec<u8>) {
    for label in name.split('.') {
        out.push(label.len() as u8);
        out.extend_from_slice(label.as_bytes());
    }
    out.push(0);
}

#[test]
fn mdns_parses_ptr_srv_a_with_compression_and_prefers_http() {
    // Sanity-check query encoding has QU bit set (0x8001).
    let q = encode_query(1, SERVICE_HTTP, 12);
    assert_eq!(&q[q.len() - 4..], &[0x00, 0x0C, 0x80, 0x01]);

    // Build a synthetic Avahi-style mDNS response containing:
    // Answer 1: PTR _xbmc-jsonrpc._tcp.local -> CoreELEC._xbmc-jsonrpc._tcp.local
    // Answer 2: PTR _xbmc-jsonrpc-h._tcp.local -> CoreELEC._xbmc-jsonrpc-h._tcp.local
    // Additional 1: SRV CoreELEC._xbmc-jsonrpc._tcp.local -> port 9090, CoreELEC.local
    // Additional 2: SRV CoreELEC._xbmc-jsonrpc-h._tcp.local -> port 8081, CoreELEC.local (compressed pointer!)
    // Additional 3: A CoreELEC.local -> 192.168.1.50
    let mut pkt = Vec::new();
    pkt.extend_from_slice(&0u16.to_be_bytes()); // id
    pkt.extend_from_slice(&0x8400u16.to_be_bytes()); // response + authoritative
    pkt.extend_from_slice(&0u16.to_be_bytes()); // qdcount
    pkt.extend_from_slice(&2u16.to_be_bytes()); // ancount
    pkt.extend_from_slice(&0u16.to_be_bytes()); // nscount
    pkt.extend_from_slice(&3u16.to_be_bytes()); // arcount

    // Answer 1: PTR TCP
    let tcp_svc_off = pkt.len();
    push_dns_name(SERVICE_TCP, &mut pkt);
    pkt.extend_from_slice(&12u16.to_be_bytes()); // PTR
    pkt.extend_from_slice(&1u16.to_be_bytes());
    pkt.extend_from_slice(&120u32.to_be_bytes());
    let mut rdata = Vec::new();
    rdata.push(8);
    rdata.extend_from_slice(b"CoreELEC");
    rdata.extend_from_slice(&(0xC000u16 | tcp_svc_off as u16).to_be_bytes()); // pointer to SERVICE_TCP
    pkt.extend_from_slice(&(rdata.len() as u16).to_be_bytes());
    let tcp_inst_off = pkt.len();
    pkt.extend_from_slice(&rdata);

    // Answer 2: PTR HTTP
    let http_svc_off = pkt.len();
    push_dns_name(SERVICE_HTTP, &mut pkt);
    pkt.extend_from_slice(&12u16.to_be_bytes());
    pkt.extend_from_slice(&1u16.to_be_bytes());
    pkt.extend_from_slice(&120u32.to_be_bytes());
    let mut rdata = Vec::new();
    rdata.push(8);
    rdata.extend_from_slice(b"CoreELEC");
    rdata.extend_from_slice(&(0xC000u16 | http_svc_off as u16).to_be_bytes());
    pkt.extend_from_slice(&(rdata.len() as u16).to_be_bytes());
    let http_inst_off = pkt.len();
    pkt.extend_from_slice(&rdata);

    // Additional 1: SRV TCP (port 9090)
    pkt.extend_from_slice(&(0xC000u16 | tcp_inst_off as u16).to_be_bytes());
    pkt.extend_from_slice(&33u16.to_be_bytes()); // SRV
    pkt.extend_from_slice(&1u16.to_be_bytes());
    pkt.extend_from_slice(&120u32.to_be_bytes());
    let mut srv1 = Vec::new();
    srv1.extend_from_slice(&0u16.to_be_bytes());
    srv1.extend_from_slice(&0u16.to_be_bytes());
    srv1.extend_from_slice(&9090u16.to_be_bytes());
    push_dns_name("CoreELEC.local", &mut srv1);
    pkt.extend_from_slice(&(srv1.len() as u16).to_be_bytes());
    let host_off = pkt.len() + 6; // offset of "CoreELEC.local" inside pkt
    pkt.extend_from_slice(&srv1);

    // Additional 2: SRV HTTP (port 8081, pointing to CoreELEC.local)
    pkt.extend_from_slice(&(0xC000u16 | http_inst_off as u16).to_be_bytes());
    pkt.extend_from_slice(&33u16.to_be_bytes());
    pkt.extend_from_slice(&1u16.to_be_bytes());
    pkt.extend_from_slice(&120u32.to_be_bytes());
    let mut srv2 = Vec::new();
    srv2.extend_from_slice(&0u16.to_be_bytes());
    srv2.extend_from_slice(&0u16.to_be_bytes());
    srv2.extend_from_slice(&8081u16.to_be_bytes());
    srv2.extend_from_slice(&(0xC000u16 | host_off as u16).to_be_bytes());
    pkt.extend_from_slice(&(srv2.len() as u16).to_be_bytes());
    pkt.extend_from_slice(&srv2);

    // Additional 3: A CoreELEC.local -> 192.168.1.50
    pkt.extend_from_slice(&(0xC000u16 | host_off as u16).to_be_bytes());
    pkt.extend_from_slice(&1u16.to_be_bytes()); // A
    pkt.extend_from_slice(&1u16.to_be_bytes());
    pkt.extend_from_slice(&120u32.to_be_bytes());
    pkt.extend_from_slice(&4u16.to_be_bytes());
    pkt.extend_from_slice(&[192, 168, 1, 50]);

    let mut acc = Accumulator::default();
    acc.ingest_packet(&pkt, std::net::IpAddr::V4(std::net::Ipv4Addr::new(192, 168, 1, 50)));
    let devs = acc.resolve();
    assert_eq!(devs.len(), 1, "deduplicated TCP + HTTP on same host: {devs:?}");
    assert_eq!(devs[0].name, "CoreELEC");
    assert_eq!(devs[0].host, "192.168.1.50");
    assert_eq!(devs[0].port, 8081);
    assert_eq!(devs[0].hostname.as_deref(), Some("CoreELEC.local"));
    assert!(devs[0].http_advertised);
}

#[test]
fn real_truehd_atmos_clip_bank_splices_muxes_and_deconvolves() {
    let Some(clip_dir) = avrcal_sources::coreelec_sweep::truehd::default_clip_dir() else {
        return; // skip in environments without the TrueHD Atmos clip bank
    };

    // 1. Splice ALL 20 discrete Atmos speakers in one .mka
    let all_20: Vec<String> = [
        "FL", "C", "FR", "FWL", "FWR", "SRA", "SBR", "SBL", "SLA",
        "FHL", "FHR", "TFL", "TFR", "TML", "TMR", "TRL", "TRR", "RHL", "RHR", "SW1",
    ]
    .iter()
    .map(|s| (*s).to_string())
    .collect();
    let plan_20 = avrcal_sources::coreelec_sweep::truehd::build_atmos_sweep_plan(&clip_dir, &all_20)
        .expect("build 20-speaker Atmos sweep plan");
    assert_eq!(plan_20.media_filename, "sweep.mka");
    assert_eq!(plan_20.content_type, "audio/x-matroska");
    assert_eq!(plan_20.speakers.len(), 20);
    assert_eq!(plan_20.slot_names.len(), 21);

    let mka_20_path = std::env::temp_dir().join("impulse_verify_20ch_atmos.mka");
    std::fs::write(&mka_20_path, &plan_20.wav_bytes).unwrap();
    let check_20 = match std::process::Command::new("ffmpeg")
        .args([
            "-y",
            "-v",
            "error",
            "-err_detect",
            "+crccheck+bitstream+explode",
            "-i",
            mka_20_path.to_str().unwrap(),
            "-f",
            "null",
            "-",
        ])
        .output()
    {
        Ok(out) => out,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return, // skip decode verify if ffmpeg is unavailable
        Err(e) => panic!("run ffmpeg on 20-speaker Atmos .mka: {e}"),
    };
    assert!(
        check_20.status.success() && check_20.stderr.is_empty(),
        "20-speaker Atmos .mka strict decode failed: {}",
        String::from_utf8_lossy(&check_20.stderr)
    );

    // 2. Splice, strictly FFmpeg-decode, and DSP-deconvolve a 4-speaker Atmos mix
    //    (bed FL + overhead TFL + overhead TRR + LFE SW1 + FL clock-lock repeat)
    let layout_4: Vec<String> = ["FL", "TFL", "TRR", "SW1"]
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    let plan = avrcal_sources::coreelec_sweep::truehd::build_atmos_sweep_plan(&clip_dir, &layout_4)
        .expect("build 4-speaker Atmos sweep plan");

    let mka_path = std::env::temp_dir().join("impulse_verify_atmos_4ch.mka");
    let wav_path = std::env::temp_dir().join("impulse_verify_atmos_4ch_decoded.wav");
    std::fs::write(&mka_path, &plan.wav_bytes).unwrap();

    let status = std::process::Command::new("ffmpeg")
        .args([
            "-y",
            "-v",
            "error",
            "-err_detect",
            "+crccheck+bitstream+explode",
            "-i",
            mka_path.to_str().unwrap(),
            "-c:a",
            "pcm_f32le",
            wav_path.to_str().unwrap(),
        ])
        .output()
        .expect("run ffmpeg");
    assert!(
        status.status.success(),
        "ffmpeg strict decode failed: {}",
        String::from_utf8_lossy(&status.stderr)
    );
    assert!(
        status.stderr.is_empty(),
        "ffmpeg emitted bitstream/CRC warnings: {}",
        String::from_utf8_lossy(&status.stderr)
    );

    // Sum the decoded 8-channel downmix to a synthetic mono mic capture and run avrcal-measurement-dsp!
    let wav_bytes = std::fs::read(&wav_path).unwrap();
    let data_pos = wav_bytes.windows(4).position(|w| w == b"data").expect("WAV data chunk");
    let data_len = u32::from_le_bytes(wav_bytes[data_pos + 4..data_pos + 8].try_into().unwrap()) as usize;
    let raw = &wav_bytes[data_pos + 8..data_pos + 8 + data_len];
    let n_frames = raw.len() / (8 * 4);
    assert_eq!(n_frames, plan.total_frames, "decoded sample count must match spliced plan to the exact sample");

    let mut mono = vec![0.0f32; n_frames];
    for f in 0..n_frames {
        let mut sum = 0.0f32;
        for ch in 0..8 {
            let off = (f * 8 + ch) * 4;
            sum += f32::from_le_bytes(raw[off..off + 4].try_into().unwrap());
        }
        mono[f] = sum;
    }

    let input = avrcal_measurement_dsp::CaptureInput {
        samples: mono,
        sample_rate: 48_000,
        sweep: plan.sweep.clone(),
        speakers: avrcal_sources::coreelec_sweep::speakers_of(&plan),
        trigger_frame: plan.lead_silence_frames as u64,
        stimulus_gains_db: plan.stimulus_gains_db.clone(),
    };
    let analysis = avrcal_measurement_dsp::analyze(&input, &avrcal_sources::coreelec_sweep::analysis_config())
        .expect("avrcal-measurement-dsp deconvolution of real spliced TrueHD Atmos .mka");
    assert_eq!(analysis.report.impulse_responses.len(), 5, "4 Atmos speakers + FL repeat");
    for ir in &analysis.report.impulse_responses {
        let peak = ir.samples.iter().copied().map(f32::abs).fold(0.0f32, f32::max);
        assert!(peak > 0.1, "speaker {} should have clean impulse peak, got {peak}", ir.name);
    }

    let _ = std::fs::remove_file(&wav_path);
}

#[test]
fn level_probe_wav_plays_only_center_or_left_plus_subwoofer() {
    let (p20, idx20) = build_level_probe_wav(Layout::Stereo, -12.0, -10.0, &[]).unwrap();
    assert_eq!(p20.speakers, vec!["Front Left"]);
    assert_eq!(idx20, vec![0]);
    assert!(p20.duration_seconds() < 7.0, "2.0 probe should be fast, got {:.1}s", p20.duration_seconds());

    let (p51, idx51) = build_level_probe_wav(Layout::Surround51, -12.0, -10.0, &[(5, -6.0)]).unwrap();
    assert_eq!(p51.speakers, vec!["Center", "Subwoofer 1"]);
    assert_eq!(idx51, vec![1, 5]);
    assert_eq!(p51.stimulus_gains_db, vec![(0, -12.0), (1, -28.0)]);
    assert!(p51.duration_seconds() < 9.0, "5.1 probe should be ~8s, got {:.1}s", p51.duration_seconds());

    let (p71, idx71) = build_level_probe_wav(Layout::Surround71, -12.0, -10.0, &[]).unwrap();
    assert_eq!(p71.speakers, vec!["Center", "Subwoofer 1"]);
    assert_eq!(idx71, vec![1, 7]);
}

#[test]
fn raw_coreelec_sweep_allows_manual_avr_without_receiver_ip() {
    use avrcal_capture::CaptureConfig;
    use avrcal_sources::avr_control::AvrBrand;
    use avrcal_sources::coreelec_sweep::{CoreelecMode, CoreelecSweep, CoreelecSweepConfig};
    use std::path::PathBuf;

    let sweep = CoreelecSweep::new(CoreelecSweepConfig {
        mode: CoreelecMode::Raw,
        kodi: KodiConfig { host: "192.168.1.50".into(), port: 8080, username: None, password: None },
        layout: Layout::Surround71,
        sweep_level_dbfs: -12.0,
        lfe_offset_db: -10.0,
        receiver_host: None,
        avr_brand: AvrBrand::Yamaha,
        capture: CaptureConfig { device: "hw:0".into(), rate: 48_000, channel: 1, exclusive: true },
        calibration: None,
        cal_taps: 8192,
        work_dir: PathBuf::from("/tmp/avrcal-manual-raw-test"),
        atmos_clip_dir: None,
        atmos_speakers: None,
        minidsp_units: Vec::new(),
    })
    .expect("raw CoreELEC measurement should work in manual AVR mode without a receiver IP");

    assert!(!sweep.has_receiver(), "manual Yamaha mode should not require auto volume control");
    assert_eq!(sweep.avr_backend().brand(), AvrBrand::Yamaha);
}
