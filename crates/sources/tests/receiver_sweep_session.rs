//! The measurement transaction against an in-process fake receiver that
//! models the X3800H's verified quirks:
//! - SetSpeakerGain is only *kept* once measurement mode has fully exited,
//!   and mode exit takes a few hundred ms (DIRAC_PROTOCOL.md §3);
//! - StartStimuli only plays in measurement mode; Progress streams to 1.0.
//! Faults can be injected to exercise every restore path.

use avrcal_denon::Denon;
use avrcal_dirac::DiracClient;
use avrcal_dirac::proto::*;
use avrcal_capture::synthetic::{Faults, Synthetic};
use avrcal_capture::{Backend, Recorder};
use avrcal_sources::receiver_sweep::session::{EventLog, SessionConfig, measure};
use std::collections::BTreeMap;
use std::convert::Infallible;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tonic::server::NamedService;
use tonic::{Request, Response, Status};

#[derive(Default, Clone)]
struct Faults2 {
    /// Fail StartStimuli partway (after this many progress messages).
    stream_error_after: Option<usize>,
    /// Never leave measurement mode (restore must report failure).
    stuck_in_measure: bool,
    /// Progress stops at this value instead of 1.0.
    stop_at: Option<f32>,
    /// Entering measurement mode drops the physical volume to MV00
    /// (observed: MV40 -> MV00, DIRAC_PROTOCOL.md §3 failures).
    mv_reset_on_measure: bool,
    /// Sweep engine stuck at 32 kHz after a failed export.
    engine_32k: bool,
}

struct State {
    mode: OperationMode,
    gain: f64,
    measure_exit_at: Option<Instant>,
    prepared: bool,
    prepared_with: Option<StimuliPrepare>,
    bass: Arc<Mutex<BTreeMap<String, String>>>,
    bass_at_start: Option<BTreeMap<String, String>>,
    mode_at_start: Option<OperationMode>,
    stimuli_gain: BTreeMap<i32, f64>,
    stimuli_gain_at_start: Option<BTreeMap<i32, f64>>,
    /// GetStimuliGain fails this many more times (the X3800H's occasional
    /// "basic_string::_M_construct null not valid").
    stimuli_gain_failures: usize,
    faults: Faults2,
    calls: Vec<String>,
    mv: Arc<Mutex<String>>,
}

impl State {
    fn measure_now(&self) -> bool {
        self.mode.measure_enabled || self.measure_exit_at.is_some_and(|t| Instant::now() < t)
    }
}

#[derive(Clone)]
struct Fake(Arc<Mutex<State>>);

impl NamedService for Fake {
    const NAME: &'static str = "dio.endpoint.EndpointDevice";
}

type BoxFut<T> = Pin<Box<dyn Future<Output = T> + Send>>;

struct Unary<F>(F);
impl<Q, R, F> tonic::server::UnaryService<Q> for Unary<F>
where
    F: FnMut(Q) -> Result<R, Status>,
    R: Send + 'static,
{
    type Response = R;
    type Future = BoxFut<Result<Response<R>, Status>>;
    fn call(&mut self, req: Request<Q>) -> Self::Future {
        let r = (self.0)(req.into_inner()).map(Response::new);
        Box::pin(async move { r })
    }
}

type ProgressStream = Pin<Box<dyn tokio_stream::Stream<Item = Result<Progress, Status>> + Send>>;
struct Play(Arc<Mutex<State>>);
impl tonic::server::ServerStreamingService<StimuliStart> for Play {
    type Response = Progress;
    type ResponseStream = ProgressStream;
    type Future = BoxFut<Result<Response<ProgressStream>, Status>>;
    fn call(&mut self, _: Request<StimuliStart>) -> Self::Future {
        let st = self.0.clone();
        Box::pin(async move {
            let (measure, prepared, faults) = {
                let s = st.lock().unwrap();
                (s.measure_now(), s.prepared, s.faults.clone())
            };
            if !measure || !prepared {
                return Err(Status::unknown("dldsp stimuli start failed"));
            }
            {
                let mut s = st.lock().unwrap();
                let bass = s.bass.lock().unwrap().clone();
                s.bass_at_start = Some(bass);
                s.mode_at_start = Some(s.mode.clone());
                s.stimuli_gain_at_start = Some(s.stimuli_gain.clone());
            }
            let stream = async_stream(faults);
            Ok(Response::new(stream))
        })
    }
}

fn async_stream(f: Faults2) -> ProgressStream {
    let (tx, rx) = tokio::sync::mpsc::channel(16);
    tokio::spawn(async move {
        let steps = 10;
        for i in 1..=steps {
            tokio::time::sleep(Duration::from_millis(30)).await;
            if f.stream_error_after == Some(i) {
                let _ = tx.send(Err(Status::internal("playback failed"))).await;
                return;
            }
            let p = i as f32 / steps as f32;
            if f.stop_at.is_some_and(|s| p > s) {
                return;
            }
            if tx.send(Ok(Progress { progress: p, message: String::new() })).await.is_err() {
                return;
            }
        }
    });
    Box::pin(tokio_stream::wrappers::ReceiverStream::new(rx))
}

type NoteStream = Pin<Box<dyn tokio_stream::Stream<Item = Result<NotificationInfo, Status>> + Send>>;
struct Notes;
impl tonic::server::StreamingService<ClientNotificationInfo> for Notes {
    type Response = NotificationInfo;
    type ResponseStream = NoteStream;
    type Future = BoxFut<Result<Response<NoteStream>, Status>>;
    fn call(&mut self, req: Request<tonic::Streaming<ClientNotificationInfo>>) -> Self::Future {
        Box::pin(async move {
            let mut inbound = req.into_inner();
            let (tx, rx) = tokio::sync::mpsc::channel(8);
            tokio::spawn(async move {
                use tokio_stream::StreamExt;
                while let Some(Ok(_)) = inbound.next().await {
                    if tx.send(Ok(NotificationInfo { changes: vec![] })).await.is_err() {
                        return;
                    }
                }
            });
            Ok(Response::new(Box::pin(tokio_stream::wrappers::ReceiverStream::new(rx)) as NoteStream))
        })
    }
}

impl tower_service::Service<http::Request<tonic::body::Body>> for Fake {
    type Response = http::Response<tonic::body::Body>;
    type Error = Infallible;
    type Future = BoxFut<Result<Self::Response, Infallible>>;
    fn poll_ready(&mut self, _: &mut Context<'_>) -> Poll<Result<(), Infallible>> {
        Poll::Ready(Ok(()))
    }
    fn call(&mut self, req: http::Request<tonic::body::Body>) -> Self::Future {
        let st = self.0.clone();
        let method = req.uri().path().rsplit('/').next().unwrap_or("").to_string();
        st.lock().unwrap().calls.push(method.clone());
        macro_rules! unary {
            ($q:ty, $r:ty, $f:expr) => {{
                let st = st.clone();
                let codec = tonic_prost::ProstCodec::<$r, $q>::default();
                let f = $f;
                Box::pin(async move {
                    let mut g = tonic::server::Grpc::new(codec);
                    Ok(g.unary(Unary(move |q: $q| f(&st, q)), req).await)
                }) as Self::Future
            }};
        }
        match method.as_str() {
            "GetDeviceInfo" => unary!(Void, DeviceInfo, |_: &Arc<Mutex<State>>, _| Ok(DeviceInfo {
                manufacturer: "Denon".into(),
                model_name: "AVR-X3800H".into(),
                num_speakers: 6,
                ..Default::default()
            })),
            "GetOperationMode" => unary!(Void, OperationMode, |s: &Arc<Mutex<State>>, _| {
                let s = s.lock().unwrap();
                let mut m = s.mode.clone();
                m.measure_enabled = s.measure_now();
                Ok(m)
            }),
            "SetOperationMode" => unary!(OperationMode, Void, |s: &Arc<Mutex<State>>, m: OperationMode| {
                let mut s = s.lock().unwrap();
                if m.measure_enabled && !s.mode.measure_enabled && s.faults.mv_reset_on_measure {
                    *s.mv.lock().unwrap() = "00".into();
                }
                if !m.measure_enabled && s.mode.measure_enabled {
                    if s.faults.stuck_in_measure {
                        return Ok(Void {});
                    }
                    s.measure_exit_at = Some(Instant::now() + Duration::from_millis(400));
                }
                s.mode = m;
                Ok(Void {})
            }),
            "GetSpeakerGain" => unary!(Void, Gain, |s: &Arc<Mutex<State>>, _| Ok(Gain { gain: s.lock().unwrap().gain })),
            "GetStimuliGainInfo" => unary!(Void, GainInfo, |_: &Arc<Mutex<State>>, _| {
                Ok(GainInfo { min_value: -12.0, step_size: 0.5, max_value: 0.0, units: String::new() })
            }),
            "GetStimuliGain" => unary!(Index, StimuliGain, |s: &Arc<Mutex<State>>, i: Index| {
                let mut st = s.lock().unwrap();
                if st.stimuli_gain_failures > 0 {
                    st.stimuli_gain_failures -= 1;
                    return Err(Status::unknown("basic_string::_M_construct null not valid"));
                }
                Ok(StimuliGain { index: i.i, gain: *st.stimuli_gain.get(&i.i).unwrap_or(&0.0) })
            }),
            "SetStimuliGain" => unary!(StimuliGain, Void, |s: &Arc<Mutex<State>>, g: StimuliGain| {
                s.lock().unwrap().stimuli_gain.insert(g.index, g.gain);
                Ok(Void {})
            }),
            "SetSpeakerGain" => unary!(Gain, Void, |s: &Arc<Mutex<State>>, g: Gain| {
                let mut s = s.lock().unwrap();
                // Quirk: a gain set while leaving measurement mode is dropped.
                if !s.mode.measure_enabled && s.measure_exit_at.is_some_and(|t| Instant::now() < t) {
                    return Ok(Void {});
                }
                s.gain = g.gain;
                Ok(Void {})
            }),
            "GetSpeakerGainInfo" => unary!(Void, GainInfo, |_: &Arc<Mutex<State>>, _| Ok(GainInfo {
                min_value: -80.0,
                step_size: 0.5,
                max_value: 18.0,
                units: String::new()
            })),
            "GetSpeakerInfo" => unary!(Index, SpeakerInfo, |_: &Arc<Mutex<State>>, i: Index| Ok(SpeakerInfo {
                name: format!("speaker {}", i.i),
                ..Default::default()
            })),
            "GetLogSweepInfo" => unary!(Variant, LogSweepInfo, |s: &Arc<Mutex<State>>, v: Variant| Ok(LogSweepInfo {
                variant: v.v,
                samplerate: if s.lock().unwrap().faults.engine_32k { 32000.0 } else { 48000.0 },
                start_freq: 10.0,
                end_freq: 24000.0,
                length: 240000,
                silence: 24000,
                num_periods: 1,
                fade_out_tail_hz: 300.0
            })),
            "PrepareStimuli" => unary!(StimuliPrepare, Void, |s: &Arc<Mutex<State>>, req: StimuliPrepare| {
                let mut st = s.lock().unwrap();
                st.prepared = true;
                st.prepared_with = Some(req);
                drop(st);
                Ok(Void {})
            }),
            "StartStimuli" => {
                let play = Play(st.clone());
                Box::pin(async move {
                    let mut g = tonic::server::Grpc::new(tonic_prost::ProstCodec::<Progress, StimuliStart>::default());
                    Ok(g.server_streaming(play, req).await)
                })
            }
            "Notifications" => Box::pin(async move {
                let mut g = tonic::server::Grpc::new(
                    tonic_prost::ProstCodec::<NotificationInfo, ClientNotificationInfo>::default(),
                );
                Ok(g.streaming(Notes, req).await)
            }),
            _ => Box::pin(async move { Ok(Status::unimplemented("").into_http()) }),
        }
    }
}

/// Fake Denon telnet: MV? and MVxx.
fn original_bass() -> BTreeMap<String, String> {
    [
        ("SSCFRFRO", "070"), ("SSCFRCEN", "080"), ("SSCFRSBK", "080"), ("SSCFRSUA", "100"), ("SSSWO", "L+M"), ("SSLFL", "120"),
        ("SSLEVFL", "435"), ("SSLEVSL", "43"), ("SSLEVSR", "475"), ("SSLEVSW", "50"),
    ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

/// `ignore_write`: a write the receiver silently ignores (e.g. "SSSWO L+M").
async fn fake_denon_with(mv: Arc<Mutex<String>>, bass: Arc<Mutex<BTreeMap<String, String>>>, ignore_write: Arc<Mutex<Option<String>>>) -> u16 {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let (mut s, _) = l.accept().await.unwrap();
            let mv = mv.clone();
            let bass = bass.clone();
            let ignore_write = ignore_write.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 64];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let cmd = String::from_utf8_lossy(&buf[..n]).trim_end_matches('\r').to_string();
                let bass_reply = |b: &BTreeMap<String, String>, prefix: &str| -> String {
                    let mut r: String = b.iter().filter(|(k, _)| k.starts_with(prefix)).map(|(k, v)| format!("{k} {v}\r")).collect();
                    if prefix == "SSCFR" || prefix == "SSLEV" {
                        r.push_str(&format!("{prefix} END\r"));
                    }
                    r
                };
                let reply = if let Some(prefix) = cmd.strip_suffix(" ?").filter(|p| ["SSCFR", "SSSWO", "SSLFL", "SSLEV"].contains(p)) {
                    bass_reply(&bass.lock().unwrap(), prefix)
                } else if let Some((k, v)) = cmd.split_once(' ').filter(|(k, _)| k.starts_with("SSCFR") || k.starts_with("SSLEV") || *k == "SSSWO" || *k == "SSLFL") {
                    if ignore_write.lock().unwrap().as_deref() == Some(cmd.as_str()) {
                        String::new()
                    } else {
                        // Like the AVR-X3800H: other speakers can be full band
                        // only while the fronts are; otherwise they clamp to 40 Hz.
                        let mut b = bass.lock().unwrap();
                        // ...and surround back only while the surrounds are.
                        let needs = if k == "SSCFRSBK" { "SSCFRSUA" } else { "SSCFRFRO" };
                        let v = if k.starts_with("SSCFR") && k != "SSCFRFRO" && v == "FUL" && b.get(needs).map(String::as_str) != Some("FUL") {
                            "040"
                        } else {
                            v
                        };
                        b.insert(k.to_string(), v.to_string());
                        format!("{k} {v}\r")
                    }
                } else if cmd == "MV?" {
                    format!("MV{}\r", mv.lock().unwrap())
                } else if let Some(v) = cmd.strip_prefix("MV") {
                    *mv.lock().unwrap() = v.to_string();
                    format!("MV{v}\r")
                } else {
                    String::new()
                };
                let _ = s.write_all(reply.as_bytes()).await;
            });
        }
    });
    port
}

struct Rig {
    state: Arc<Mutex<State>>,
    mv: Arc<Mutex<String>>,
    bass: Arc<Mutex<BTreeMap<String, String>>>,
    dirac: DiracClient,
    denon: Denon,
}

async fn rig(faults: Faults2) -> Rig {
    rig_with(faults, None, OperationMode::default()).await
}

async fn rig_with(faults: Faults2, ignore_write: Option<&str>, mode: OperationMode) -> Rig {
    let mv = Arc::new(Mutex::new("00".to_string()));
    let bass = Arc::new(Mutex::new(original_bass()));
    let state = Arc::new(Mutex::new(State {
        mode,
        gain: -13.5,
        measure_exit_at: None,
        prepared: false,
        prepared_with: None,
        bass: bass.clone(),
        bass_at_start: None,
        mode_at_start: None,
        stimuli_gain: BTreeMap::new(),
        stimuli_gain_at_start: None,
        stimuli_gain_failures: 0,
        faults,
        calls: vec![],
        mv: mv.clone(),
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let svc = Fake(state.clone());
    tokio::spawn(async move {
        tonic::transport::Server::builder()
            .add_service(svc)
            .serve_with_incoming(tokio_stream::wrappers::TcpListenerStream::new(listener))
            .await
            .unwrap();
    });
    let dirac = DiracClient::connect(&addr.to_string()).await.unwrap();
    let port = fake_denon_with(mv.clone(), bass.clone(), Arc::new(Mutex::new(ignore_write.map(str::to_string)))).await;
    let mut denon = Denon::new("127.0.0.1");
    denon.port = port;
    denon.quiet = Duration::from_millis(30);
    Rig { state, mv, dirac, denon, bass }
}

fn recorder(faults: Faults) -> Recorder {
    Recorder::start_with(move || Ok(Box::new(Synthetic::new(48000, 480, faults)) as Box<dyn Backend>)).unwrap()
}

fn cfg() -> SessionConfig {
    SessionConfig {
        level_db: -35.0,
        pre_roll: Duration::from_millis(100),
        tail: Duration::from_millis(100),
        ..SessionConfig::default()
    }
}

fn assert_restored(r: &Rig) {
    let s = r.state.lock().unwrap();
    assert!(!s.mode.measure_enabled, "measurement mode left on");
    assert_eq!(s.gain, -13.5, "Dirac gain not restored");
    assert_eq!(*r.mv.lock().unwrap(), "00", "physical volume not restored");
}

#[tokio::test(flavor = "multi_thread")]
async fn successful_session_restores_through_the_gain_quirk() {
    let r = rig(Faults2::default()).await;
    let rec = recorder(Faults::default());
    let (_tx, rx) = tokio::sync::watch::channel(false);
    let mut log = EventLog::new();
    let out = measure(&r.dirac, Some(&r.denon), &rec, &cfg(), &mut log, rx).await;
    assert_eq!(out.status, "captured", "{:?}", out.error);
    assert_eq!(out.receiver_restored, Some(true));
    assert!((out.final_progress - 1.0).abs() < 1e-6);
    assert_restored(&r);
    let names: Vec<&str> = log.events.iter().map(|e| e.event.as_str()).collect();
    let pos = |n: &str| names.iter().position(|x| *x == n).unwrap_or_else(|| panic!("no {n}: {names:?}"));
    assert!(pos("capture_ready") < pos("measurement_mode_entered"));
    assert!(pos("playback_requested") < pos("playback_completed"));
    assert!(pos("playback_completed") < pos("receiver_restored"));
    // Capture frames advance with the session (the analysis trigger).
    assert!(log.events[pos("playback_requested")].capture_frame > 0);
    let rec = rec.stop();
    assert!(rec.summary.sample_integrity_ok);
}

#[tokio::test(flavor = "multi_thread")]
async fn microphone_failure_mid_sweep_cancels_and_restores() {
    let r = rig(Faults2::default()).await;
    // Gap after ~0.3 s of audio: during or just before the sweep.
    let rec = recorder(Faults { gap_after_block: Some((30, 50)), ..Faults::default() });
    let (_tx, rx) = tokio::sync::watch::channel(false);
    let out = measure(&r.dirac, Some(&r.denon), &rec, &cfg(), &mut EventLog::new(), rx).await;
    assert_eq!(out.status, "failed");
    assert!(out.error.unwrap().contains("microphone"));
    assert_eq!(out.receiver_restored, Some(true));
    assert_restored(&r);
}

#[tokio::test(flavor = "multi_thread")]
async fn stream_error_and_incomplete_sweep_fail_and_restore() {
    for faults in [
        Faults2 { stream_error_after: Some(4), ..Default::default() },
        Faults2 { stop_at: Some(0.5), ..Default::default() },
    ] {
        let r = rig(faults).await;
        let rec = recorder(Faults::default());
        let (_tx, rx) = tokio::sync::watch::channel(false);
        let out = measure(&r.dirac, Some(&r.denon), &rec, &cfg(), &mut EventLog::new(), rx).await;
        assert_eq!(out.status, "failed", "{:?}", out.error);
        assert_eq!(out.receiver_restored, Some(true));
        assert_restored(&r);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn cancellation_restores() {
    let r = rig(Faults2::default()).await;
    let rec = recorder(Faults::default());
    let (tx, rx) = tokio::sync::watch::channel(false);
    let mut c = cfg();
    c.pre_roll = Duration::from_secs(5);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(300)).await;
        let _ = tx.send(true);
    });
    let t0 = Instant::now();
    let out = measure(&r.dirac, Some(&r.denon), &rec, &c, &mut EventLog::new(), rx).await;
    assert_eq!(out.status, "cancelled");
    assert!(t0.elapsed() < Duration::from_secs(4));
    assert_eq!(out.receiver_restored, Some(true));
    assert_restored(&r);
}

#[tokio::test(flavor = "multi_thread")]
async fn restore_failure_is_reported_not_hidden() {
    let r = rig(Faults2 { stuck_in_measure: true, ..Default::default() }).await;
    let rec = recorder(Faults::default());
    let (_tx, rx) = tokio::sync::watch::channel(false);
    let out = measure(&r.dirac, Some(&r.denon), &rec, &cfg(), &mut EventLog::new(), rx).await;
    assert_eq!(out.status, "failed");
    assert_eq!(out.receiver_restored, Some(false));
    assert!(out.restoration_error.unwrap().contains("mode"));
    // Volume is deliberately left low when the mode cannot be restored.
    assert_eq!(r.state.lock().unwrap().gain, -35.0);
}

#[tokio::test(flavor = "multi_thread")]
async fn refuses_without_touching_the_receiver() {
    let r = rig(Faults2::default()).await;
    r.state.lock().unwrap().mode.measure_enabled = true;
    let rec = recorder(Faults::default());
    let (_tx, rx) = tokio::sync::watch::channel(false);
    let out = measure(&r.dirac, Some(&r.denon), &rec, &cfg(), &mut EventLog::new(), rx).await;
    assert_eq!(out.status, "failed");
    assert_eq!(out.receiver_restored, None, "nothing was changed, so nothing to restore");
    let calls = r.state.lock().unwrap().calls.clone();
    assert!(!calls.iter().any(|c| c.starts_with("Set") || c == "PrepareStimuli" || c == "StartStimuli"), "{calls:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn physical_volume_reset_by_measurement_mode_is_set_again() {
    let r = rig(Faults2 { mv_reset_on_measure: true, ..Default::default() }).await;
    let rec = recorder(Faults::default());
    let (_tx, rx) = tokio::sync::watch::channel(false);
    let mut log = EventLog::new();
    let out = measure(&r.dirac, Some(&r.denon), &rec, &cfg(), &mut log, rx).await;
    assert_eq!(out.status, "captured", "{:?}", out.error);
    let names: Vec<&str> = log.events.iter().map(|e| e.event.as_str()).collect();
    let verified = names.iter().position(|n| *n == "physical_volume_verified").unwrap();
    let requested = names.iter().position(|n| *n == "playback_requested").unwrap();
    let first_progress = names.iter().position(|n| *n == "playback_progress").unwrap();
    assert!(verified < requested, "MV re-set after pre-roll, before playback");
    assert_eq!(names[first_progress + 1], "physical_volume_during_playback", "MV checked at the first progress message");
    assert_restored(&r);
}

#[tokio::test(flavor = "multi_thread")]
async fn sweep_engine_stuck_at_32k_is_refused_without_changes() {
    let r = rig(Faults2 { engine_32k: true, ..Default::default() }).await;
    let rec = recorder(Faults::default());
    let (_tx, rx) = tokio::sync::watch::channel(false);
    let out = measure(&r.dirac, Some(&r.denon), &rec, &cfg(), &mut EventLog::new(), rx).await;
    assert_eq!(out.status, "failed");
    assert!(out.error.unwrap().contains("32000"));
    assert_eq!(out.receiver_restored, None);
    assert!(!r.state.lock().unwrap().calls.iter().any(|c| c.starts_with("Set")));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_stimulus_type_and_speakers_are_the_ones_asked_for() {
    let r = rig(Faults2::default()).await;
    let rec = recorder(Faults::default());
    let (_tx, rx) = tokio::sync::watch::channel(false);
    let mut log = EventLog::new();
    let c = SessionConfig { stimulus: StimuliType::PinkNoiseStimulus, speakers: vec![1], ..cfg() };
    let out = measure(&r.dirac, Some(&r.denon), &rec, &c, &mut log, rx).await;
    assert_eq!(out.receiver_restored, Some(true), "{:?}", out.error);
    let p = r.state.lock().unwrap().prepared_with.clone().expect("PrepareStimuli sent");
    let stim = p.stimulus.unwrap();
    assert_eq!(stim.r#type, StimuliType::PinkNoiseStimulus as i32);
    assert_eq!(p.speaker_idxs, [1]);
    assert!(!p.loop_mode);
    drop(rec);
}

#[tokio::test(flavor = "multi_thread")]
async fn pink_probe_plays_pink_noise_and_records_probe_windows() {
    let r = rig(Faults2::default()).await;
    let rec = recorder(Faults::default());
    let (_tx, rx) = tokio::sync::watch::channel(false);
    let mut log = EventLog::new();
    let c = SessionConfig { pink_probe_duration: Some(Duration::from_millis(200)), ..cfg() };
    let out = measure(&r.dirac, Some(&r.denon), &rec, &c, &mut log, rx).await;
    assert_eq!(out.status, "captured", "{:?}", out.error);
    assert_eq!(out.receiver_restored, Some(true), "{:?}", out.restoration_error);
    assert!(!out.probe_windows.is_empty(), "expected at least one pink-noise probe window");
    assert!(out.probe_windows.iter().all(|w| w.end_frame >= w.start_frame));
    let p = r.state.lock().unwrap().prepared_with.clone().expect("PrepareStimuli sent");
    assert_eq!(p.stimulus.unwrap().r#type, StimuliType::PinkNoiseStimulus as i32);
    drop(rec);
}

#[tokio::test(flavor = "multi_thread")]
async fn bass_management_is_off_during_the_sweep_and_restored() {
    let r = rig(Faults2::default()).await;
    let rec = recorder(Faults::default());
    let (_tx, rx) = tokio::sync::watch::channel(false);
    let mut log = EventLog::new();
    let out = measure(&r.dirac, Some(&r.denon), &rec, &cfg(), &mut log, rx).await;
    assert_eq!(out.receiver_restored, Some(true), "{:?} {:?}", out.error, out.restoration_error);
    let during = r.state.lock().unwrap().bass_at_start.clone().expect("stimulus started");
    assert_eq!(during["SSCFRFRO"], "FUL");
    assert_eq!(during["SSCFRCEN"], "FUL");
    assert_eq!(during["SSCFRSUA"], "FUL");
    assert_eq!(during["SSCFRSBK"], "FUL", "surround back after the surrounds");
    assert_eq!(during["SSSWO"], "LFE");
    assert_eq!(during["SSLFL"], "250");
    for ch in ["SSLEVFL", "SSLEVSL", "SSLEVSR", "SSLEVSW"] {
        assert_eq!(during[ch], "50", "{ch}: trims at 0 dB while measuring");
    }
    assert_eq!(*r.bass.lock().unwrap(), original_bass(), "restored exactly");
    drop(rec);
}

#[tokio::test(flavor = "multi_thread")]
async fn dirac_filters_are_off_during_the_sweep_and_restored() {
    let on = OperationMode { gain_enabled: true, delay_enabled: true, filtering_enabled: true, ..OperationMode::default() };
    let r = rig_with(Faults2::default(), None, on.clone()).await;
    let rec = recorder(Faults::default());
    let (_tx, rx) = tokio::sync::watch::channel(false);
    let mut log = EventLog::new();
    let out = measure(&r.dirac, Some(&r.denon), &rec, &cfg(), &mut log, rx).await;
    assert_eq!(out.receiver_restored, Some(true), "{:?} {:?}", out.error, out.restoration_error);
    let during = r.state.lock().unwrap().mode_at_start.clone().expect("stimulus started");
    assert!(during.measure_enabled);
    assert!(!during.filtering_enabled && !during.gain_enabled && !during.delay_enabled, "{during:?}");
    assert_eq!(r.state.lock().unwrap().mode, on, "Dirac mode restored");
    drop(rec);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bass_setting_that_does_not_restore_is_reported() {
    let r = rig_with(Faults2::default(), Some("SSSWO L+M"), OperationMode::default()).await;
    let rec = recorder(Faults::default());
    let (_tx, rx) = tokio::sync::watch::channel(false);
    let mut log = EventLog::new();
    let out = measure(&r.dirac, Some(&r.denon), &rec, &cfg(), &mut log, rx).await;
    assert_eq!(out.receiver_restored, Some(false));
    assert!(out.restoration_error.as_deref().unwrap_or("").contains("SSSWO"), "{:?}", out.restoration_error);
    assert_eq!(*r.mv.lock().unwrap(), "00", "the rest is still restored");
    drop(rec);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_speakers_stimulus_gain_is_set_for_the_sweep_and_restored() {
    let r = rig(Faults2::default()).await;
    r.state.lock().unwrap().stimuli_gain.insert(5, -2.5);
    let rec = recorder(Faults::default());
    let (_tx, rx) = tokio::sync::watch::channel(false);
    let mut log = EventLog::new();
    let c = SessionConfig { stimulus_gains: vec![(5, -12.0)], ..cfg() };
    let out = measure(&r.dirac, Some(&r.denon), &rec, &c, &mut log, rx).await;
    assert_eq!(out.receiver_restored, Some(true), "{:?} {:?}", out.error, out.restoration_error);
    let during = r.state.lock().unwrap().stimuli_gain_at_start.clone().expect("stimulus started");
    assert_eq!(during.get(&5), Some(&-12.0));
    assert_eq!(r.state.lock().unwrap().stimuli_gain.get(&5), Some(&-2.5), "restored");
    assert!(log.events.iter().any(|e| e.event == "stimulus_gain_set"), "recorded with the capture");
    drop(rec);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_occasional_stimulus_gain_read_error_is_retried() {
    let r = rig(Faults2::default()).await;
    r.state.lock().unwrap().stimuli_gain_failures = 1;
    let rec = recorder(Faults::default());
    let (_tx, rx) = tokio::sync::watch::channel(false);
    let mut log = EventLog::new();
    let c = SessionConfig { stimulus_gains: vec![(5, -12.0)], ..cfg() };
    let out = measure(&r.dirac, Some(&r.denon), &rec, &c, &mut log, rx).await;
    assert_eq!(out.status, "captured", "{:?}", out.error);
    assert_eq!(out.receiver_restored, Some(true));
    drop(rec);
}
