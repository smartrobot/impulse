//! The measurement sequence against a fake receiver that answers each
//! command as the wire spec describes and records the order it saw.

use avrcal_sources::audyssey_mic::{AudysseyMic, Session, StartOptions, channels_from_status};
use avrcal_sources::{Event, Source, SourceError};
use avrcal_measurement::Mic;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use avrcal_sources::fake::AudysseyFake as Fake;

async fn serve(f: Fake) -> u16 {
    f.serve().await
}

fn status(mic: bool, chs: Value, mode: &str) -> Value {
    Fake::status(mic, chs, mode)
}

fn fake(status: Value, connect: Vec<(&'static str, &'static str)>, polarity_fl: &'static str) -> Fake {
    Fake { status, connect, polarity_fl, drop_on: None, delay_on: None, log: Arc::new(Mutex::new(Vec::new())) }
}


#[test]
fn channel_list_follows_chsetup_and_mixes_subs() {
    let s = status(true, json!([{"FL":"S"},{"C":"S"},{"FR":"S"},{"SLA":"N"},{"SWMIX1":"E"},{"SWMIX2":"E"},{"SWMIX3":"N"}]), "N/A");
    let (ids, subs, _) = channels_from_status(&s).unwrap();
    assert_eq!(ids, ["FL", "C", "FR", "SW1"], "SLA skipped, mixed SW2 measured as SW1");
    assert_eq!(subs, 2);
    let s = status(true, json!([{"FL":"S"},{"SWMIX1":"E"},{"SWMIX2":"E"}]), "Directional");
    assert_eq!(channels_from_status(&s).unwrap().0, ["FL", "SW1", "SW2"]);
}

#[tokio::test]
async fn two_positions_in_the_app_order_become_a_measurement_set() {
    let f = fake(status(true, json!([{"FL":"S"},{"C":"S"},{"FR":"S"},{"SWMIX1":"E"},{"SWMIX2":"N"}]), "N/A"), vec![("C", "N")], "N");
    let log = f.log.clone();
    let port = serve(f).await;
    let mut s = Session::start("127.0.0.1", port, &StartOptions::default()).await.unwrap();
    s.set_pause(Duration::ZERO);
    let mut progress = 0;
    let p0 = s.measure_position(0, |_, _| progress += 1).await.unwrap();
    assert!(p0.warnings.is_empty());
    assert!(progress >= 8, "INPROGRESS reported per channel");
    s.measure_position(1, |_, _| {}).await.unwrap();
    let set = s.measurement_set().unwrap();
    let positions = s.finish().await.unwrap();
    assert_eq!(positions.len(), 2);

    let log = log.lock().unwrap().clone();
    let cmds: Vec<&str> = log.iter().map(|l| l.split(' ').next().unwrap()).collect();
    assert_eq!(&cmds[..4], ["GET_AVRINF", "GET_AVRSTS", "ENTER_AUDY", "ABORT_OPRT"]);
    assert_eq!(log[4], r#"SET_POSNUM {"Position":1,"ChSetup":["FL","C","FR","SW1"]}"#);
    let second = log.iter().position(|l| l.starts_with(r#"SET_POSNUM {"Position":2"#)).unwrap();
    assert_eq!(log[second], r#"SET_POSNUM {"Position":2,"ChSetup":["FL","FR","SW1"]}"#, "C reported absent at position 1");
    assert!(!log[..second].iter().any(|l| l == r#"GET_RESPON {"ChData":"C"}"#), "no response fetched for an absent channel");
    assert_eq!(cmds.iter().filter(|c| **c == "ABORT_OPRT").count(), 1, "ABORT_OPRT only at the first position");
    assert_eq!(*cmds.last().unwrap(), "EXIT_AUDMD");

    assert_eq!(set.positions(), [0, 1]);
    assert_eq!(set.channels(), ["FL", "FR", "SW1"]);
    let fl = set.get(1, "FL").unwrap();
    assert_eq!(fl.samples.len(), 16384);
    assert_eq!(fl.reference_index, 171, "SysDelay is the shared reference");
    assert_eq!((fl.samples[0], fl.samples[5]), (1000.0, 1005.0), "decoded and multiplied by ResponseCoef");
    assert!(matches!(set.manifest.mic, Mic::Audyssey { correction_applied: false }));
}

#[tokio::test]
async fn reversed_front_polarity_is_ignored_and_responses_still_fetched() {
    let f = fake(status(true, json!([{"FL":"S"},{"FR":"S"}]), "N/A"), vec![], "R");
    let port = serve(f).await;
    let mut s = Session::start("127.0.0.1", port, &StartOptions::default()).await.unwrap();
    s.set_pause(Duration::ZERO);
    let p0 = s.measure_position(0, |_, _| {}).await.unwrap();
    assert!(p0.warnings.is_empty(), "polarity detection is handled uniformly by Impulse, not Audyssey's flag");
    assert!(p0.channels.iter().all(|c| c.samples.is_some()), "responses still fetched");
    s.cancel().await.unwrap();
}

#[tokio::test]
async fn refuses_to_start_without_the_mic_unless_told_to() {
    let f = fake(status(false, json!([{"FL":"S"}]), "N/A"), vec![], "N");
    let log = f.log.clone();
    let port = serve(f).await;
    let err = Session::start("127.0.0.1", port, &StartOptions::default()).await.err().unwrap();
    assert!(err.to_string().contains("mic is not plugged in"), "{err}");
    assert!(!log.lock().unwrap().iter().any(|l| l.starts_with("ENTER_AUDY")), "never entered Audyssey mode");

    let f = fake(status(false, json!([{"FL":"S"}]), "N/A"), vec![], "N");
    let port = serve(f).await;
    let s = Session::start("127.0.0.1", port, &StartOptions { require_ready: false, ..Default::default() }).await.unwrap();
    s.cancel().await.unwrap();
}

// --- the Source interface ---

fn three_channels() -> Fake {
    fake(status(true, json!([{"FL":"S"},{"C":"S"},{"FR":"S"}]), "N/A"), vec![], "N")
}

async fn mic(port: u16) -> AudysseyMic {
    let mut m = AudysseyMic::start("127.0.0.1", port, &StartOptions::default()).await.unwrap();
    m.set_pause(Duration::ZERO);
    m
}

fn cmds(log: &Arc<Mutex<Vec<String>>>) -> Vec<String> {
    log.lock().unwrap().iter().map(|l| l.split(' ').next().unwrap().to_string()).collect()
}

#[tokio::test]
async fn source_measures_positions_into_a_set() {
    let f = three_channels();
    let port = serve(f).await;
    let mut m = mic(port).await;
    let (_tx, cancel) = tokio::sync::watch::channel(false);
    let mut events = Vec::new();
    let r0 = m.measure_position(0, &mut |e| events.push(e), cancel.clone()).await.unwrap();
    let r1 = m.measure_position(1, &mut |_| {}, cancel).await.unwrap();
    for r in [&r0, &r1] {
        assert_eq!(r.channels.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), ["FL", "C", "FR"]);
        assert!(r.channels.iter().all(|c| c.measured));
        assert!(r.failed.is_none() && r.receiver_restored.is_none());
    }
    assert_eq!(r1.position, 1);
    assert!(events.iter().any(|e| matches!(e, Event::Progress { channel, .. } if channel == "C")));
    assert_eq!(m.measurement_set().unwrap().responses.len(), 6);
    m.close().await.unwrap();
}

#[tokio::test]
async fn cancel_leaves_audyssey_mode_and_keeps_positions() {
    let f = three_channels();
    let log = f.log.clone();
    let port = serve(f).await;
    let mut m = mic(port).await;
    let (tx, cancel) = tokio::sync::watch::channel(false);
    m.measure_position(0, &mut |_| {}, cancel.clone()).await.unwrap();
    tx.send(true).unwrap();
    let err = m.measure_position(1, &mut |_| {}, cancel.clone()).await.unwrap_err();
    assert!(matches!(err, SourceError::Cancelled), "{err}");
    let c = cmds(&log);
    assert_eq!(&c[c.len() - 2..], ["ABORT_OPRT", "EXIT_AUDMD"]);
    assert_eq!(m.measurement_set().unwrap().responses.len(), 3, "position 0 kept");

    // An ended source refuses and sends nothing.
    let before = log.lock().unwrap().len();
    let (_tx2, fresh) = tokio::sync::watch::channel(false);
    let err = m.measure_position(1, &mut |_| {}, fresh).await.unwrap_err();
    assert!(matches!(err, SourceError::Ended), "{err}");
    assert_eq!(log.lock().unwrap().len(), before);
    m.close().await.unwrap();
}

#[tokio::test]
async fn fake_drop_on_closes_the_connection() {
    let mut f = avrcal_sources::fake::AudysseyFake::new(&["FL", "C"]);
    f.drop_on = Some(("START_CHNL", 1));
    let log = f.log.clone();
    let port = f.serve().await;
    let mut m = mic(port).await;
    let (_tx, cancel) = tokio::sync::watch::channel(false);
    let err = m.measure_position(0, &mut |_| {}, cancel).await.unwrap_err();
    assert!(matches!(err, SourceError::Failed(_)), "{err}");
    assert!(avrcal_sources::fake::AudysseyFake::commands(&log).contains(&"START_CHNL".to_string()));
}
