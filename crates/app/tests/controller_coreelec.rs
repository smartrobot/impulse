//! Controller tests for the CoreELEC post-EQ verification session.

use avrcal_app::controller::{Controller, CoreelecStart};
use avrcal_sources::coreelec_sweep::CoreelecMode;
use avrcal_sources::coreelec_sweep::wav::Layout;

fn coreelec() -> CoreelecStart {
    CoreelecStart {
        mode: CoreelecMode::PostEq,
        kodi_host: "192.168.1.50".into(),
        kodi_port: 8080,
        kodi_user: None,
        kodi_password: None,
        layout: Layout::Surround51,
        sweep_level_dbfs: -12.0,
        lfe_offset_db: -10.0,
        receiver_host: Some("192.168.1.87".into()),
        device: "umik".into(),
        channel: 1,
        exclusive: true,
        calibration: None,
        atmos_clip_dir: None,
        atmos_speakers: None,
    }
}

#[tokio::test]
async fn coreelec_runs_level_check_when_receiver_present_and_supports_use_or_skip() {
    let tmp = tempfile::tempdir().unwrap();
    let c = Controller::new(tmp.path().join("work"));
    let v = c.start_coreelec(coreelec()).await.unwrap();
    assert_eq!(v.kind.as_deref(), Some("coreelec"));
    assert!(!v.level_ready, "CoreELEC with an AVR IP starts with auto level check");
    assert_eq!(v.channels, vec!["FL", "C", "FR", "SRA", "SLA", "SW1"]);
    assert_eq!(v.next_position, Some(0));
    assert!(c.is_active());

    // Measuring before level check is refused.
    assert!(c.measure(0, &mut |_| {}).await.is_err());

    // Applying a settled level marks the session ready and stores level_db + gains.
    let v = c.use_level(-26.5, vec![(5, -8.0)]).await.unwrap();
    assert!(v.level_ready);
    assert_eq!(v.level_db, Some(-26.5));
    assert_eq!(v.stimulus_gains, vec![(5, -8.0)]);

    // Skipping level check keeps AVR volume untouched while staying ready.
    let v = c.skip_level().await.unwrap();
    assert!(v.level_ready);
    assert_eq!(v.level_db, None);
    assert!(v.stimulus_gains.is_empty());

    c.end().await.unwrap();
    assert!(!c.is_active());
    assert_eq!(c.view().await.kind, None);

    // Without a receiver IP, Post-EQ CoreELEC skips the AVR level check automatically.
    let mut no_rx = coreelec();
    no_rx.receiver_host = None;
    let v = c.start_coreelec(no_rx).await.unwrap();
    assert!(v.level_ready);
    c.end().await.unwrap();

    // Atmos layout automatically resolves the bundled clip bank with no manual clip dir.
    let mut atmos = coreelec();
    atmos.atmos_speakers = Some(
        ["FL", "C", "FR", "SRA", "SBR", "SBL", "SLA", "TFL", "TFR", "TRL", "TRR", "SW1"]
            .into_iter()
            .map(String::from)
            .collect(),
    );
    let v = c.start_coreelec(atmos).await.unwrap();
    assert_eq!(v.channels.len(), 12);
    assert!(v.channels.contains(&"TFL".to_string()));
    assert!(v.channels.contains(&"TRR".to_string()));
    c.end().await.unwrap();
}

#[tokio::test]
async fn coreelec_validates_levels_and_hosts() {
    let tmp = tempfile::tempdir().unwrap();
    let c = Controller::new(tmp.path().join("work"));

    let mut bad_level = coreelec();
    bad_level.sweep_level_dbfs = 0.0; // above -3 dBFS max
    assert!(c.start_coreelec(bad_level).await.is_err());

    let mut bad_lfe = coreelec();
    bad_lfe.lfe_offset_db = 5.0; // must be <= 0 dB
    assert!(c.start_coreelec(bad_lfe).await.is_err());

    let mut bad_rx = coreelec();
    bad_rx.receiver_host = Some("not-an-ip".into());
    assert!(c.start_coreelec(bad_rx).await.is_err());

    let mut empty_kodi = coreelec();
    empty_kodi.kodi_host = "   ".into();
    assert!(c.start_coreelec(empty_kodi).await.is_err());

    let mut raw_no_rx = coreelec();
    raw_no_rx.mode = CoreelecMode::Raw;
    raw_no_rx.receiver_host = None;
    assert!(c.start_coreelec(raw_no_rx).await.is_err(), "raw mode requires receiver IP for bass/EQ bypass");
}
