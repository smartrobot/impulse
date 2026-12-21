//! The slot upload transaction against a fake receiver that enforces the
//! rules observed on the X3800H (DIRAC_WRITES_RESEARCH.md).

use avrcal_denon::Denon;
use avrcal_dirac::DiracClient;
use avrcal_dirac::proto::*;
use avrcal_dirac_filters::design::{CellDesign, SlotDesign};
use avrcal_dirac_filters::upload::{UploadError, UploadOptions, delete_own_slot, upload};
use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tonic::server::NamedService;
use tonic::{Request, Response, Status};

#[derive(Default, Clone)]
struct Faults {
    fail_filter_cell_at: Option<usize>,
    names_unimplemented: bool,
    occupied_by: Option<String>,
    engine_32k: bool,
    import_never: bool,
    notifications_busy: bool,
    /// Native Dirac selection stays on while a slot is active, even with
    /// filtering off (models a selection the restore could not clear).
    dirac_sticky: bool,
    /// Observed 2026-12-19: after a REST clear the persisted filtering request
    /// re-applies the stale index (and filtering) this many times.
    stale_reapply: u32,
    /// Surround mode follows the input signal: MS writes other than MSSTEREO
    /// are ignored (a Dolby mode cannot be restored without a Dolby source).
    ms_follows_source: bool,
    /// Telnet replies interleave unsolicited status lines; every other query
    /// returns only an unsolicited line, without its answer.
    interleave: bool,
}

#[derive(Default)]
struct State {
    slots: BTreeMap<i32, String>,
    pending: Option<SlotInfo>,
    selected: Option<(i32, i32)>,
    sent: BTreeSet<(i32, i32, i32)>,
    filter_cell_calls: usize,
    common: bool,
    gain_delay: BTreeSet<i32>,
    faults: Faults,
    calls: Vec<String>,
    mv: String,
    muted: bool,
    mode: OperationMode,
    active: i32,
    import_at: Option<std::time::Instant>,
    uuids: BTreeMap<i32, Uuid>,
    native: BTreeMap<String, String>,
    stale_pending: Option<i32>,
    telnet_calls: usize,
}

impl State {
    fn imported(&self) -> bool {
        self.active >= 0
            && (self.mode.filtering_enabled || self.faults.dirac_sticky)
            && self.import_at.is_some_and(|t| std::time::Instant::now() >= t)
    }
}

fn mrfir_info(variant: i32) -> MrfirInfo {
    let rate = [32000.0, 32000.0, 44100.0, 44100.0, 48000.0, 48000.0][variant as usize];
    let cross = variant % 2 == 1;
    let delays = match variant / 2 {
        0 => [736, 136, 68, 0],
        1 => [1015, 188, 94, 0],
        _ => [1104, 204, 102, 0],
    };
    MrfirInfo {
        variant,
        samplerate: rate,
        layers: (0..4)
            .map(|i| MrfirLayerInfo {
                num_fir_taps: if cross && i < 3 { 0 } else { 256 },
                max_bulk_delay: if cross { 0 } else { delays[i] },
                resample_info_variant: if i == 0 { -1 } else { 0 },
            })
            .collect(),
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
struct Commit(Arc<Mutex<State>>);
impl tonic::server::ServerStreamingService<Index> for Commit {
    type Response = Progress;
    type ResponseStream = ProgressStream;
    type Future = BoxFut<Result<Response<ProgressStream>, Status>>;
    fn call(&mut self, req: Request<Index>) -> Self::Future {
        let st = self.0.clone();
        let slot = req.into_inner().i;
        Box::pin(async move {
            {
                let mut s = st.lock().unwrap();
                let pending = s.pending.take().ok_or_else(|| Status::failed_precondition("no transfer"))?;
                if s.sent.len() != 36 * 3 || !s.common || s.gain_delay.len() != 6 {
                    return Err(Status::failed_precondition(format!("incomplete transfer: {} cells", s.sent.len())));
                }
                if let Some(u) = pending.unique_id { s.uuids.insert(slot, u); }
                s.slots.insert(slot, pending.name);
            }
            let items: Vec<Result<Progress, Status>> =
                [0.25f32, 0.5, 0.75, 1.0].iter().map(|&p| Ok(Progress { progress: p, message: String::new() })).collect();
            Ok(Response::new(Box::pin(tokio_stream::iter(items)) as ProgressStream))
        })
    }
}

type NoteStream = Pin<Box<dyn tokio_stream::Stream<Item = Result<NotificationInfo, Status>> + Send>>;
struct Notes(bool);
impl tonic::server::StreamingService<ClientNotificationInfo> for Notes {
    type Response = NotificationInfo;
    type ResponseStream = NoteStream;
    type Future = BoxFut<Result<Response<NoteStream>, Status>>;
    fn call(&mut self, _req: Request<tonic::Streaming<ClientNotificationInfo>>) -> Self::Future {
        let busy = self.0;
        Box::pin(async move {
            if busy { return Err(Status::resource_exhausted("client already connected")); }
            Ok(Response::new(Box::pin(tokio_stream::iter(vec![Ok(NotificationInfo { changes: vec![] })])) as NoteStream))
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
                let f = $f;
                Box::pin(async move {
                    let mut g = tonic::server::Grpc::new(tonic_prost::ProstCodec::<$r, $q>::default());
                    Ok(g.unary(Unary(move |q: $q| f(&mut *st.lock().unwrap(), q)), req).await)
                }) as Self::Future
            }};
        }
        match method.as_str() {
            "GetActiveSlot" => unary!(Void, Index, |s: &mut State, _| {
                if let Some(p) = s.stale_pending.take() {
                    s.active = p;
                    s.mode.filtering_enabled = true;
                }
                Ok(Index { i: s.active })
            }),
            "SetActiveSlot" => unary!(Index, Void, |s: &mut State, i: Index| {
                if i.i < 0 || i.i > 2 { return Err(Status::invalid_argument("index out of range")); }
                s.active = i.i;
                if !s.faults.import_never { s.import_at = Some(std::time::Instant::now() + Duration::from_millis(300)); }
                Ok(Void {})
            }),
            "GetOperationMode" => unary!(Void, OperationMode, |s: &mut State, _| Ok(s.mode.clone())),
            "SetOperationMode" => unary!(OperationMode, Void, |s: &mut State, m: OperationMode| { s.mode = m; Ok(Void {}) }),
            "GetLogSweepInfo" => unary!(Variant, LogSweepInfo, |s: &mut State, _| Ok(LogSweepInfo {
                samplerate: if s.faults.engine_32k { 32000.0 } else { 48000.0 }, ..Default::default()
            })),
            "GetDeviceInfo" => unary!(Void, DeviceInfo, |_: &mut State, _| Ok(DeviceInfo { num_speakers: 6, ..Default::default() })),
            "GetSpeakerInfo" => unary!(Index, SpeakerInfo, |_: &mut State, i: Index| Ok(SpeakerInfo { name: format!("spk{}", i.i), ..Default::default() })),
            "GetSlotInfo" => unary!(Index, SlotInfo, |s: &mut State, i: Index| {
                let name = s.slots.get(&i.i).cloned().or_else(|| s.faults.occupied_by.clone()).unwrap_or_default();
                let unique_id = s.uuids.get(&i.i).copied();
                Ok(SlotInfo { slot_index: i.i, num_inputs: 6, num_outputs: 6, num_sections: 1, creation_time: if name.is_empty() { 0 } else { 1 }, name, unique_id, ..Default::default() })
            }),
            "GetFilterInfo" => unary!(FilterInfoQuery, FilterInfo, |_: &mut State, q: FilterInfoQuery| {
                if q.r#type == FilterType::ResampleFilter as i32 {
                    return Ok(FilterInfo { info: Some(filter_info::Info::Resample(ResampleInfo {
                        variant: 0, r#type: 1,
                        stages: vec![ResampleStageInfo { factor: 4, max_coeffs: Some(resample_stage_info::MaxCoeffs::NumFirTaps(39)) }],
                    })) });
                }
                Ok(FilterInfo { info: Some(filter_info::Info::Mrfir(mrfir_info(q.variant))) })
            }),
            "BeginFilterTransfer" => unary!(SlotInfo, Void, |s: &mut State, info: SlotInfo| {
                s.pending = Some(info);
                s.sent.clear();
                s.common = false;
                s.gain_delay.clear();
                Ok(Void {})
            }),
            "SetFilterChannelNames" => unary!(ChannelNames, Void, |s: &mut State, n: ChannelNames| {
                if s.faults.names_unimplemented { return Err(Status::unimplemented("")); }
                assert_eq!(n.inputs.len(), 6);
                Ok(Void {})
            }),
            "SetTransferCell" => unary!(CellIndex, Void, |s: &mut State, c: CellIndex| {
                s.selected = Some((c.input_idx, c.output_idx));
                Ok(Void {})
            }),
            "SetFilterCell" => unary!(FilterCell, Void, |s: &mut State, c: FilterCell| {
                s.filter_cell_calls += 1;
                if s.faults.fail_filter_cell_at == Some(s.filter_cell_calls) { return Err(Status::internal("injected failure")); }
                if s.selected != Some((c.input_idx, c.output_idx)) { return Err(Status::failed_precondition("cell not selected")); }
                let Some(filter_cell::Filter::Mrfir(m)) = c.filter else { return Err(Status::invalid_argument("not mrfir")) };
                let info = m.info.ok_or_else(|| Status::invalid_argument("no info"))?;
                let expected = mrfir_info(info.variant);
                for (l, lim) in m.layers.iter().zip(&expected.layers) {
                    if l.fir.as_ref().map_or(0, |f| f.fir_taps.len()) as i32 != lim.num_fir_taps || l.bulk_delay > lim.max_bulk_delay {
                        return Err(Status::invalid_argument("layer outside limits"));
                    }
                }
                if !s.sent.insert((c.input_idx, c.output_idx, info.variant)) {
                    return Err(Status::internal("Cell has already been set"));
                }
                Ok(Void {})
            }),
            "SetFilterCommon" => unary!(FilterCommon, Void, |s: &mut State, c: FilterCommon| {
                let Some(filter_common::Common::Resample(r)) = c.common else { return Err(Status::invalid_argument("no resampler")) };
                let Some(resample_stage::Coeffs::Fir(f)) = &r.stages[0].coeffs else { return Err(Status::invalid_argument("no fir")) };
                assert_eq!(f.fir_taps.len(), 39);
                s.common = true;
                Ok(Void {})
            }),
            "SetInputGainDelay" => unary!(GainDelay, Void, |s: &mut State, g: GainDelay| { s.gain_delay.insert(g.input_idx); Ok(Void {}) }),
            // Observed: deleting does not clear a stale active index.
            "DeleteSlot" => unary!(Index, Void, |s: &mut State, i: Index| { s.slots.remove(&i.i); s.uuids.remove(&i.i); s.faults.occupied_by = None; Ok(Void {}) }),
            "Notifications" => {
                let busy = st.lock().unwrap().faults.notifications_busy;
                Box::pin(async move {
                    let mut g = tonic::server::Grpc::new(tonic_prost::ProstCodec::<NotificationInfo, ClientNotificationInfo>::default());
                    Ok(g.streaming(Notes(busy), req).await)
                })
            }
            "EndFilterTransfer" => {
                let commit = Commit(st.clone());
                Box::pin(async move {
                    let mut g = tonic::server::Grpc::new(tonic_prost::ProstCodec::<Progress, Index>::default());
                    Ok(g.server_streaming(commit, req).await)
                })
            }
            _ => Box::pin(async move { Ok(Status::unimplemented("").into_http()) }),
        }
    }
}

async fn fake_denon(state: Arc<Mutex<State>>) -> u16 {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let (mut sock, _) = l.accept().await.unwrap();
            let st = state.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 64];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let cmd = String::from_utf8_lossy(&buf[..n]).trim_end_matches('\r').to_string();
                let reply = {
                    let mut s = st.lock().unwrap();
                    s.telnet_calls += 1;
                    let unsolicited_only = s.faults.interleave && cmd.ends_with('?') && s.telnet_calls % 2 == 0;
                    let native_reply = |s: &State, q: &str| -> Option<String> {
                        let key = match q { "SPPR ?" => "SPPR ", "SI?" => "SI", "MS?" => "MS", "PSMULTEQ: ?" => "PSMULTEQ:", "PSDYNEQ ?" => "PSDYNEQ ", "PSDYNVOL ?" => "PSDYNVOL ", _ => return None };
                        s.native.get(key).cloned()
                    };
                    if unsolicited_only {
                        "SSTTLSL 50\r".into()
                    } else if let Some(line) = native_reply(&s, cmd.as_str()) {
                        if s.faults.interleave { format!("SSTTLSR 50\r{line}\r") } else { format!("{line}\r") }
                    } else if s.faults.ms_follows_source && cmd.starts_with("MS") && !cmd.ends_with('?') && cmd != "MSSTEREO" {
                        String::new()
                    } else if let Some(key) = ["SPPR ", "SI", "MS", "PSMULTEQ:", "PSDYNEQ ", "PSDYNVOL "].iter().find(|k| cmd.starts_with(**k) && !cmd.ends_with('?')) {
                        s.native.insert(key.to_string(), cmd.clone());
                        format!("{cmd}\r")
                    } else { match cmd.as_str() {
                        "OPDLS ?" => format!("OPDLSSL1IMP OFF\rOPDLSSL2IMP OFF\rOPDLSSL3IMP {}\r", if s.imported() { "ON" } else { "OFF" }),
                        "PSDIRAC ?" => format!("PSDIRAC {}\r", if s.imported() { (s.active + 1).to_string() } else { "OFF".into() }),
                        "SSLEV ?" => "SSLEVFL 500\rSSLEVC 500\rSSLEV END\r".into(),
                        "SSSDE ?" => "SSSDEFL 0350\rSSSDE END\r".into(),
                        "SSCFR ?" => "SSCFRFL 080\rSSCFR END\r".into(),
                        "MV00" => { s.mv = "00".into(); "MV00\r".into() }
                        "MV?" => format!("MV{}\r", s.mv),
                        "MU?" => format!("{}\r", if s.muted { "MUON" } else { "MUOFF" }),
                        "MUON" => { s.muted = true; "MUON\r".into() }
                        "MUOFF" => { s.muted = false; "MUOFF\r".into() }
                        _ => String::new(),
                    } }
                };
                let _ = sock.write_all(reply.as_bytes()).await;
            });
        }
    });
    port
}

async fn fake_rest(state: Arc<Mutex<State>>) -> u16 {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let (mut sock, _) = l.accept().await.unwrap();
            let st = state.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 1024];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let body = if req.starts_with("PUT /api/active-slot?index=-1 ") {
                    let mut s = st.lock().unwrap();
                    if s.faults.stale_reapply > 0 && s.active >= 0 {
                        s.faults.stale_reapply -= 1;
                        s.stale_pending = Some(s.active);
                    }
                    s.active = -1;
                    String::new()
                } else if req.starts_with("GET /api/active-slot ") {
                    format!("{{\"index\":{}}}", st.lock().unwrap().active)
                } else {
                    "null".into()
                };
                let _ = sock.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}", body.len()).as_bytes()).await;
            });
        }
    });
    port
}

fn native_defaults() -> BTreeMap<String, String> {
    [("SPPR ", "SPPR 1"), ("SI", "SIBD"), ("MS", "MSSTEREO"), ("PSMULTEQ:", "PSMULTEQ:OFF"), ("PSDYNEQ ", "PSDYNEQ OFF"), ("PSDYNVOL ", "PSDYNVOL OFF")]
        .into_iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
}

async fn rig(faults: Faults) -> (Arc<Mutex<State>>, DiracClient, Denon) {
    let state = Arc::new(Mutex::new(State { faults, mv: "00".into(), active: -1, native: native_defaults(), ..Default::default() }));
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
    let port = fake_denon(state.clone()).await;
    let mut d = Denon::new("127.0.0.1");
    d.port = port;
    d.quiet = Duration::from_millis(30);
    (state, dirac, d)
}

#[tokio::test(flavor = "multi_thread")]
async fn identity_upload_sends_each_cell_once_and_commits() {
    let (st, dirac, d) = rig(Faults::default()).await;
    let r = upload(&dirac, Some(&d), &SlotDesign::identity(6, 0.5), &UploadOptions::new(2, "avrcal test")).await.unwrap();
    assert!(r.committed);
    assert_eq!((r.cells_sent, r.filter_cells_sent), (36, 108));
    assert_eq!(r.commit_progress.last(), Some(&1.0));
    assert_eq!(r.readback_name.as_deref(), Some("avrcal test"));
    assert_eq!(r.mute_restored, Some(true));
    let s = st.lock().unwrap();
    assert!(!s.muted, "mute restored to its previous (off) state");
    assert_eq!(s.slots.get(&2).map(String::as_str), Some("avrcal test"));
    // Order: Begin, names, cells, common, gain/delay, commit.
    let pos = |m: &str| s.calls.iter().position(|c| c == m).unwrap();
    assert!(pos("BeginFilterTransfer") < pos("SetFilterChannelNames"));
    assert!(pos("SetFilterChannelNames") < pos("SetTransferCell"));
    assert!(s.calls.iter().rposition(|c| c == "SetFilterCell").unwrap() < pos("SetFilterCommon"));
    assert!(pos("SetInputGainDelay") < pos("EndFilterTransfer"));
    assert!(!s.calls.iter().any(|c| c == "SetActiveSlot" || c == "SetOperationMode"), "upload never activates");
}

#[tokio::test(flavor = "multi_thread")]
async fn cross_terms_use_only_the_lowest_layer() {
    let (_st, dirac, d) = rig(Faults::default()).await;
    let mut design = SlotDesign::identity(6, 0.5);
    let mut cross = CellDesign::default();
    cross.layers[3].taps = vec![0.001];
    design.cells.insert((0, 1, 48000), cross);
    upload(&dirac, Some(&d), &design, &UploadOptions::new(2, "x")).await.unwrap();
    // A base-rate tap on a cross cell is refused before anything is written.
    let (st2, dirac2, d2) = rig(Faults::default()).await;
    design.cells.insert((0, 1, 32000), CellDesign::gain(0.1));
    let e = upload(&dirac2, Some(&d2), &design, &UploadOptions::new(2, "x")).await.unwrap_err();
    assert!(matches!(e, UploadError::Design(_)), "{e}");
    assert!(!st2.lock().unwrap().calls.iter().any(|c| c == "BeginFilterTransfer"));
}

#[tokio::test(flavor = "multi_thread")]
async fn failure_mid_transfer_deletes_only_our_partial_slot() {
    let (st, dirac, d) = rig(Faults { fail_filter_cell_at: Some(40), ..Default::default() }).await;
    let e = upload(&dirac, Some(&d), &SlotDesign::identity(6, 0.5), &UploadOptions::new(2, "avrcal test")).await.unwrap_err();
    assert!(e.to_string().contains("injected"), "{e}");
    let s = st.lock().unwrap();
    assert!(s.calls.iter().any(|c| c == "DeleteSlot"));
    assert!(!s.muted, "mute restored even on failure");
}

#[tokio::test(flavor = "multi_thread")]
async fn refuses_occupied_slot_and_wrong_volume_without_writing() {
    let (st, dirac, d) = rig(Faults { occupied_by: Some("Dirac Live (user)".into()), ..Default::default() }).await;
    let e = upload(&dirac, Some(&d), &SlotDesign::identity(6, 0.5), &UploadOptions::new(2, "avrcal test")).await.unwrap_err();
    assert!(matches!(e, UploadError::Refused(_)), "{e}");
    assert!(!st.lock().unwrap().calls.iter().any(|c| c.starts_with("Set") || c == "BeginFilterTransfer" || c == "DeleteSlot"));
    // delete_own_slot never deletes someone else's slot.
    assert!(delete_own_slot(&dirac, 2, "avrcal test").await.is_err());

    let (st2, dirac2, d2) = rig(Faults::default()).await;
    st2.lock().unwrap().mv = "45".into();
    let e = upload(&dirac2, Some(&d2), &SlotDesign::identity(6, 0.5), &UploadOptions::new(2, "t")).await.unwrap_err();
    assert!(e.to_string().contains("MV45"), "{e}");
}

#[tokio::test(flavor = "multi_thread")]
async fn channel_names_unimplemented_is_tolerated_and_own_slot_can_be_deleted() {
    let (st, dirac, d) = rig(Faults { names_unimplemented: true, ..Default::default() }).await;
    let r = upload(&dirac, Some(&d), &SlotDesign::identity(6, 1.0), &UploadOptions::new(1, "mine")).await.unwrap();
    assert_eq!(r.channel_names.as_deref(), Some("unimplemented"));
    delete_own_slot(&dirac, 1, "mine").await.unwrap();
    assert!(st.lock().unwrap().slots.get(&1).is_none());
}

use avrcal_dirac::rest::DiracRest;
use avrcal_dirac_filters::activation::{ActivationOptions, RestoreOptions, activate, restore, snapshot};

fn fast_activation() -> ActivationOptions {
    ActivationOptions { poll_interval: Duration::from_millis(150), max_polls: 20, ..ActivationOptions::default() }
}

fn fast_restore() -> RestoreOptions {
    RestoreOptions { stable_for: Duration::from_millis(400), give_up_after: Duration::from_secs(5), poll_interval: Duration::from_millis(100) }
}

#[tokio::test(flavor = "multi_thread")]
async fn full_cycle_upload_activate_restore() {
    let (st, dirac, d) = rig(Faults::default()).await;
    let rest = DiracRest::new("127.0.0.1", fake_rest(st.clone()).await);
    let saved = snapshot(&dirac, &d).await.unwrap();
    assert!(!saved.muted);
    let up = upload(&dirac, Some(&d), &SlotDesign::identity(6, 0.5), &UploadOptions::new(2, "avrcal test")).await.unwrap();
    let uuid = up.unique_id.map(|(high, low)| Uuid { high, low }).unwrap();
    d.command("MUON").await.unwrap(); // the verified tests activated while muted
    let act = activate(&dirac, &d, 2, &fast_activation()).await.unwrap();
    assert!(act.confirmed, "{:?}", act.polls);
    assert!(act.polls.iter().rev().take(2).all(|p| p.matched));
    // Order: filtering requested before and after selection.
    {
        let s = st.lock().unwrap();
        let sel = s.calls.iter().position(|c| c == "SetActiveSlot").unwrap();
        assert!(s.calls[..sel].iter().any(|c| c == "SetOperationMode"));
        assert!(s.calls[sel..].iter().any(|c| c == "SetOperationMode"));
        let notes = s.calls.iter().position(|c| c == "Notifications").unwrap();
        assert!(notes < sel, "measurement exit before selection");
    }
    let r = restore(&dirac, &d, &rest, 2, Some(("avrcal test", uuid)), &saved, &fast_restore()).await;
    assert!(r.verified, "{:?}", r.errors);
    let s = st.lock().unwrap();
    assert_eq!(s.active, -1, "stale active index cleared via REST");
    assert!(s.slots.get(&2).is_none());
    assert!(!s.mode.filtering_enabled);
    assert!(!s.muted, "mute restored to the snapshot");
}

#[tokio::test(flavor = "multi_thread")]
async fn engine_at_32k_refuses_upload_and_activation() {
    let (st, dirac, d) = rig(Faults { engine_32k: true, ..Default::default() }).await;
    let e = upload(&dirac, Some(&d), &SlotDesign::identity(6, 0.5), &UploadOptions::new(2, "t")).await.unwrap_err();
    assert!(e.to_string().contains("32000"), "{e}");
    d.command("MUON").await.unwrap();
    assert!(activate(&dirac, &d, 2, &fast_activation()).await.is_err());
    assert!(!st.lock().unwrap().calls.iter().any(|c| c == "BeginFilterTransfer" || c == "SetActiveSlot"));
}

#[tokio::test(flavor = "multi_thread")]
async fn concurrent_client_refuses_activation_before_any_change() {
    let (st, dirac, d) = rig(Faults { notifications_busy: true, ..Default::default() }).await;
    upload(&dirac, Some(&d), &SlotDesign::identity(6, 0.5), &UploadOptions::new(2, "t")).await.unwrap();
    d.command("MUON").await.unwrap();
    let e = activate(&dirac, &d, 2, &fast_activation()).await.unwrap_err();
    assert!(e.to_string().contains("another client"), "{e}");
    let s = st.lock().unwrap();
    assert!(!s.calls.iter().any(|c| c == "SetActiveSlot" || c == "SetOperationMode"));
}

#[tokio::test(flavor = "multi_thread")]
async fn import_that_never_completes_is_reported_and_restore_still_verifies() {
    let (st, dirac, d) = rig(Faults { import_never: true, ..Default::default() }).await;
    let rest = DiracRest::new("127.0.0.1", fake_rest(st.clone()).await);
    let saved = snapshot(&dirac, &d).await.unwrap();
    let up = upload(&dirac, Some(&d), &SlotDesign::identity(6, 0.5), &UploadOptions::new(2, "t")).await.unwrap();
    d.command("MUON").await.unwrap();
    let mut opts = fast_activation();
    opts.max_polls = 4;
    let act = activate(&dirac, &d, 2, &opts).await.unwrap();
    assert!(!act.confirmed);
    let uuid = up.unique_id.map(|(high, low)| Uuid { high, low }).unwrap();
    let r = restore(&dirac, &d, &rest, 2, Some(("t", uuid)), &saved, &fast_restore()).await;
    assert!(r.verified, "{:?}", r.errors);
}

#[tokio::test(flavor = "multi_thread")]
async fn restore_never_deletes_a_slot_whose_uuid_differs() {
    let (st, dirac, d) = rig(Faults::default()).await;
    let rest = DiracRest::new("127.0.0.1", fake_rest(st.clone()).await);
    let saved = snapshot(&dirac, &d).await.unwrap();
    upload(&dirac, Some(&d), &SlotDesign::identity(6, 0.5), &UploadOptions::new(2, "t")).await.unwrap();
    let r = restore(&dirac, &d, &rest, 2, Some(("t", Uuid { high: 1, low: 2 })), &saved, &fast_restore()).await;
    assert!(!r.verified);
    assert!(r.errors.iter().any(|e| e.contains("not deleting")), "{:?}", r.errors);
    assert_eq!(st.lock().unwrap().slots.get(&2).map(String::as_str), Some("t"));
}

#[tokio::test(flavor = "multi_thread")]
async fn restore_never_writes_audyssey_controls_while_dirac_is_selected() {
    let (st, dirac, d) = rig(Faults::default()).await;
    let rest = DiracRest::new("127.0.0.1", fake_rest(st.clone()).await);
    let saved = snapshot(&dirac, &d).await.unwrap();
    let up = upload(&dirac, Some(&d), &SlotDesign::identity(6, 0.5), &UploadOptions::new(2, "t")).await.unwrap();
    d.command("MUON").await.unwrap();
    assert!(activate(&dirac, &d, 2, &fast_activation()).await.unwrap().confirmed);
    // Something changed Dynamic EQ while Dirac is active, and the fake
    // ignores the REST clear so Dirac stays selected during restore.
    {
        let mut s = st.lock().unwrap();
        s.native.insert("PSDYNEQ ".into(), "PSDYNEQ ON".into());
        s.faults.dirac_sticky = true;
    }
    let rest_dead = DiracRest::new("127.0.0.1", 1); // REST unreachable: selection stays
    let uuid = up.unique_id.map(|(high, low)| Uuid { high, low }).unwrap();
    let r = restore(&dirac, &d, &rest_dead, 2, Some(("t", uuid)), &saved, &fast_restore()).await;
    assert!(!r.verified);
    assert!(r.errors.iter().any(|e| e.contains("not writing Audyssey controls")), "{:?}", r.errors);
    assert_eq!(st.lock().unwrap().native.get("PSDYNEQ ").map(String::as_str), Some("PSDYNEQ ON"), "no PSDYNEQ write");
    let _ = rest;
}

#[tokio::test(flavor = "multi_thread")]
async fn restore_reclears_a_selection_that_reapplies() {
    let (st, dirac, d) = rig(Faults { stale_reapply: 2, ..Faults::default() }).await;
    let rest = DiracRest::new("127.0.0.1", fake_rest(st.clone()).await);
    let saved = snapshot(&dirac, &d).await.unwrap();
    let up = upload(&dirac, Some(&d), &SlotDesign::identity(6, 0.5), &UploadOptions::new(2, "t")).await.unwrap();
    d.command("MUON").await.unwrap();
    assert!(activate(&dirac, &d, 2, &fast_activation()).await.unwrap().confirmed);
    let uuid = up.unique_id.map(|(high, low)| Uuid { high, low }).unwrap();
    let r = restore(&dirac, &d, &rest, 2, Some(("t", uuid)), &saved, &fast_restore()).await;
    assert!(r.verified, "{:?}", r.errors);
    assert!(r.steps.iter().any(|(n, _)| n == "reclear_selection"), "{:?}", r.steps);
    let s = st.lock().unwrap();
    assert_eq!((s.active, s.mode.filtering_enabled), (-1, false));
}

#[tokio::test(flavor = "multi_thread")]
async fn restore_warns_when_surround_mode_follows_the_source() {
    let (st, dirac, d) = rig(Faults { ms_follows_source: true, ..Faults::default() }).await;
    st.lock().unwrap().native.insert("MS".into(), "MSDOLBY AUDIO-DD+".into());
    let rest = DiracRest::new("127.0.0.1", fake_rest(st.clone()).await);
    let saved = snapshot(&dirac, &d).await.unwrap();
    let up = upload(&dirac, Some(&d), &SlotDesign::identity(6, 0.5), &UploadOptions::new(2, "t")).await.unwrap();
    d.command("MSSTEREO").await.unwrap(); // a test switched to Stereo
    let uuid = up.unique_id.map(|(high, low)| Uuid { high, low }).unwrap();
    let r = restore(&dirac, &d, &rest, 2, Some(("t", uuid)), &saved, &fast_restore()).await;
    assert!(r.verified, "{:?}", r.errors);
    assert!(r.warnings.iter().any(|w| w.contains("MS?")), "{:?}", r.warnings);
}

#[tokio::test(flavor = "multi_thread")]
async fn snapshot_and_restore_tolerate_interleaved_telnet_lines() {
    let (st, dirac, d) = rig(Faults { interleave: true, ..Faults::default() }).await;
    let rest = DiracRest::new("127.0.0.1", fake_rest(st.clone()).await);
    let saved = snapshot(&dirac, &d).await.unwrap();
    assert_eq!(saved.native.get("MS?").map(String::as_str), Some("MSSTEREO"));
    let up = upload(&dirac, Some(&d), &SlotDesign::identity(6, 0.5), &UploadOptions::new(2, "t")).await.unwrap();
    let uuid = up.unique_id.map(|(high, low)| Uuid { high, low }).unwrap();
    let r = restore(&dirac, &d, &rest, 2, Some(("t", uuid)), &saved, &fast_restore()).await;
    assert!(r.verified, "{:?}", r.errors);
}
