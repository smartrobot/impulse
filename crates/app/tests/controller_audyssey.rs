//! The controller over the Audyssey-mic source, against the fake receiver.

use avrcal_app::controller::Controller;
use avrcal_app::save::Exports;
use avrcal_sources::Event;
use avrcal_sources::fake::AudysseyFake;

fn controller() -> (Controller, tempfile::TempDir) {
    let tmp = tempfile::tempdir().unwrap();
    (Controller::new(tmp.path().join("work")), tmp)
}

#[tokio::test]
async fn measures_two_positions_and_saves() {
    let (c, tmp) = controller();
    let port = AudysseyFake::new(&["FL", "C", "FR"]).serve().await;
    let v = c.start_audyssey("127.0.0.1", port).await.unwrap();
    assert_eq!(v.kind.as_deref(), Some("audyssey"));
    assert_eq!(v.channels, ["FL", "C", "FR"]);
    assert_eq!(v.next_position, Some(0));
    let mut events = Vec::new();
    c.measure(0, &mut |e| events.push(e)).await.unwrap();
    let v = c.measure(1, &mut |_| {}).await.unwrap();
    assert!(events.iter().any(|e| matches!(e, Event::Progress { .. })));
    assert_eq!(v.positions.len(), 2);
    assert!(v.can_finish && v.ended.is_none());
    assert_eq!(v.next_position, Some(2));
    let out = tmp.path().join("out");
    let r = c.save(&out, false, &Exports { npz: true, ..Exports::default() }).await.unwrap();
    assert_eq!((r.positions, r.responses), (2, 6));
    let set = avrcal_measurement::MeasurementSet::read(&out).unwrap();
    assert_eq!(set.positions(), [0, 1]);
    c.end().await.unwrap();
    assert!(c.view().await.kind.is_none());
}

#[tokio::test]
async fn cancel_with_nothing_running_is_a_noop() {
    let (c, _tmp) = controller();
    c.cancel();
    c.cancel();
    let port = AudysseyFake::new(&["FL"]).serve().await;
    c.start_audyssey("127.0.0.1", port).await.unwrap();
    c.cancel();
    let v = c.measure(0, &mut |_| {}).await.unwrap();
    assert_eq!(v.positions.len(), 1, "an earlier cancel does not cancel the next measurement");
}

#[tokio::test]
async fn measuring_ahead_of_the_next_position_is_refused() {
    let (c, _tmp) = controller();
    let port = AudysseyFake::new(&["FL"]).serve().await;
    c.start_audyssey("127.0.0.1", port).await.unwrap();
    assert!(c.measure(2, &mut |_| {}).await.is_err());
}

#[tokio::test]
async fn dropped_connection_ends_the_session_and_keeps_positions() {
    let (c, tmp) = controller();
    let mut f = AudysseyFake::new(&["FL", "C", "FR"]);
    f.drop_on = Some(("SET_POSNUM", 2));
    let port = f.serve().await;
    c.start_audyssey("127.0.0.1", port).await.unwrap();
    c.measure(0, &mut |_| {}).await.unwrap();
    let err = c.measure(1, &mut |_| {}).await.unwrap_err();
    let v = c.view().await;
    assert!(v.ended.is_some(), "ended after: {err}");
    assert_eq!(v.positions.len(), 1);
    assert!(c.measure(1, &mut |_| {}).await.unwrap_err().contains("ended"));
    let r = c.save(&tmp.path().join("partial"), false, &Exports::default()).await.unwrap();
    assert_eq!(r.positions, 1);
}

#[tokio::test]
async fn restart_clears_positions_and_reenters() {
    let (c, _tmp) = controller();
    let f = AudysseyFake::new(&["FL", "C"]);
    let log = f.log.clone();
    let port = f.serve().await;
    c.start_audyssey("127.0.0.1", port).await.unwrap();
    c.measure(0, &mut |_| {}).await.unwrap();
    c.measure(1, &mut |_| {}).await.unwrap();
    assert!(c.measure(0, &mut |_| {}).await.unwrap_err().contains("restart"), "P0 re-measure needs a restart");
    let v = c.restart().await.unwrap();
    assert!(v.positions.is_empty() && v.next_position == Some(0));
    let cmds = AudysseyFake::commands(&log);
    let exit = cmds.iter().position(|c| c == "EXIT_AUDMD").expect("left Audyssey mode");
    assert!(cmds[exit..].iter().any(|c| c == "ENTER_AUDY"), "entered again: {cmds:?}");
    c.measure(0, &mut |_| {}).await.unwrap();
}

#[tokio::test]
async fn shutdown_ends_an_active_session() {
    let (c, _tmp) = controller();
    let f = AudysseyFake::new(&["FL"]);
    let log = f.log.clone();
    let port = f.serve().await;
    c.start_audyssey("127.0.0.1", port).await.unwrap();
    c.shutdown().await;
    assert_eq!(AudysseyFake::commands(&log).last().map(String::as_str), Some("EXIT_AUDMD"));
    assert!(c.view().await.kind.is_none());
}

#[tokio::test]
async fn is_active_answers_without_waiting_for_a_measurement() {
    let (c, _tmp) = controller();
    assert!(!c.is_active());
    let port = AudysseyFake::new(&["FL", "C"]).serve().await;
    c.start_audyssey("127.0.0.1", port).await.unwrap();
    assert!(c.is_active());
    // While a measurement holds the session, is_active still answers at once.
    let mut ignore = |_: Event| {};
    let measuring = c.measure(0, &mut ignore);
    tokio::pin!(measuring);
    tokio::select! {
        _ = &mut measuring => panic!("finished before the check"),
        _ = tokio::time::sleep(std::time::Duration::from_millis(100)) => assert!(c.is_active()),
    }
    measuring.await.unwrap();
    c.end().await.unwrap();
    assert!(!c.is_active());
}

#[tokio::test]
async fn a_session_that_is_still_starting_counts_as_active_and_is_ended_on_shutdown() {
    let (c, _tmp) = controller();
    let mut f = AudysseyFake::new(&["FL"]);
    f.delay_on = Some(("ENTER_AUDY", std::time::Duration::from_millis(400)));
    let log = f.log.clone();
    let port = f.serve().await;
    let c = std::sync::Arc::new(c);
    let starting = {
        let c = c.clone();
        tokio::spawn(async move { c.start_audyssey("127.0.0.1", port).await })
    };
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    assert!(c.is_active(), "the window close must wait while ENTER_AUDY is in flight");
    c.shutdown().await;
    starting.await.unwrap().unwrap();
    assert_eq!(AudysseyFake::commands(&log).last().map(String::as_str), Some("EXIT_AUDMD"));
    assert!(!c.is_active());
}

#[tokio::test]
async fn a_failed_start_is_not_active() {
    let (c, _tmp) = controller();
    let mut f = AudysseyFake::new(&["FL"]);
    f.status = AudysseyFake::status(false, serde_json::json!([{"FL":"S"}]), "N/A");
    let port = f.serve().await;
    assert!(c.start_audyssey("127.0.0.1", port).await.is_err());
    assert!(!c.is_active());
}

#[tokio::test]
async fn release_receiver_exits_audyssey_mode_while_keeping_review_and_save() {
    let (c, tmp) = controller();
    let f = AudysseyFake::new(&["FL", "C", "FR"]);
    let log = f.log.clone();
    let port = f.serve().await;
    c.start_audyssey("127.0.0.1", port).await.unwrap();
    c.measure(0, &mut |_| {}).await.unwrap();
    let v = c.release_receiver().await;
    assert!(v.next_position.is_none());
    assert!(v.can_finish);
    // Give background EXIT_AUDMD a moment, then verify via shutdown/wait or polling.
    for _ in 0..40 {
        if AudysseyFake::commands(&log).last().map(String::as_str) == Some("EXIT_AUDMD") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert_eq!(AudysseyFake::commands(&log).last().map(String::as_str), Some("EXIT_AUDMD"));
    // Review and Save still work from the captured MeasurementSet!
    let rev = c.review().await.unwrap();
    assert_eq!(rev.positions, [0]);
    let r = c.save(&tmp.path().join("saved"), false, &Exports::default()).await.unwrap();
    assert_eq!((r.positions, r.responses), (1, 3));
    // Re-measuring position 1 via restart cleanly re-enters Audyssey mode.
    let v = c.restart().await.unwrap();
    assert_eq!(v.next_position, Some(0));
    c.measure(0, &mut |_| {}).await.unwrap();
    c.shutdown().await;
}

#[tokio::test]
async fn review_exits_audyssey_mode_immediately() {
    let (c, _tmp) = controller();
    let f = AudysseyFake::new(&["FL", "C"]);
    let log = f.log.clone();
    let port = f.serve().await;
    c.start_audyssey("127.0.0.1", port).await.unwrap();
    c.measure(0, &mut |_| {}).await.unwrap();
    let rev = c.review().await.unwrap();
    assert_eq!(rev.positions, [0]);
    for _ in 0..40 {
        if AudysseyFake::commands(&log).last().map(String::as_str) == Some("EXIT_AUDMD") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert_eq!(AudysseyFake::commands(&log).last().map(String::as_str), Some("EXIT_AUDMD"));
    c.shutdown().await;
}

#[tokio::test]
async fn sub_level_matching_streams_spl_and_stops_cleanly() {
    let (c, _tmp) = controller();
    let mut f = AudysseyFake::new(&["FL", "C", "FR"]);
    f.status = AudysseyFake::status(
        true,
        serde_json::json!([{"FL":"S"},{"C":"S"},{"FR":"S"},{"SWMIX1":"E"}]),
        "N/A",
    );
    let log = f.log.clone();
    let port = f.serve().await;
    let v = c.start_audyssey("127.0.0.1", port).await.unwrap();
    assert_eq!(v.sub_channels, [1]);
    assert!(!v.level_ready, "subwoofer present -> start at subwoofer level check");

    let mut spls = Vec::new();
    c.audyssey_sub_level(1, &mut |e| {
        if let Event::Level { peak_dbfs } = e {
            spls.push(peak_dbfs);
        }
    })
    .await
    .unwrap();
    assert_eq!(spls, [74.5, 75.0, 75.5]);
    let cmds = AudysseyFake::commands(&log);
    assert!(cmds.contains(&"START_LVLM".to_string()));
    assert_eq!(cmds.last().map(String::as_str), Some("ABORT_OPRT"));

    let v = c.skip_level().await.unwrap();
    assert!(v.level_ready);
    c.measure(0, &mut |_| {}).await.unwrap();
    c.shutdown().await;
}
