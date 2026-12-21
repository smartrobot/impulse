//! The USB-mic session's level check gate (no receiver needed: the gate is
//! checked before anything reaches the network).

use avrcal_app::controller::{Controller, UsbStart};

fn usb() -> UsbStart {
    UsbStart { host: "192.0.2.1".into(), device: "umik".into(), channel: 1, exclusive: true, level_db: -45.0, calibration: None }
}

#[tokio::test]
async fn positions_wait_for_the_level_check() {
    let tmp = tempfile::tempdir().unwrap();
    let c = Controller::new(tmp.path().join("work"));
    let v = c.start_usb(usb()).await.unwrap();
    assert!(!v.level_ready, "a USB session starts without a level");
    let err = c.measure(0, &mut |_| {}).await.unwrap_err();
    assert!(err.contains("level check"), "{err}");
    let v = c.use_level(-27.5, vec![(5, -12.0)]).await.unwrap();
    assert!(v.level_ready);
    assert_eq!(v.level_db, Some(-27.5));
    assert_eq!(v.stimulus_gains, [(5, -12.0)]);
}

#[tokio::test]
async fn a_level_outside_the_receiver_range_is_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let c = Controller::new(tmp.path().join("work"));
    c.start_usb(usb()).await.unwrap();
    assert!(c.use_level(-5.0, vec![]).await.is_err());
    assert!(c.use_level(-30.0, vec![(5, -20.0)]).await.is_err(), "stimulus gain below -12 dB");
}
