//! The Impulse desktop app's backend: the measurement walkthrough over
//! `avrcal-sources` plus the `impulse://` app host and DSP runtime.
//! the window toolkit; [`commands`] exposes it to the page.

pub mod app_bridge;
pub mod apps;
pub mod commands;
pub mod controller;
pub mod dsp_api;
pub mod forge;
pub mod library;
pub mod minidsp;
pub mod positions;
pub mod protocol;
pub mod review;
pub mod save;
pub mod sdk_gen;
pub mod upload;
pub mod workdir;

use app_bridge::ScopedFiles;
use apps::AppManager;
use controller::Controller;
use dsp_api::DspRuntime;
use library::{CalibrationLibrary, MeasurementLibrary};
use tauri::{Manager, RunEvent};

/// Start the app.
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .register_uri_scheme_protocol(protocol::SCHEME, |ctx, request| {
            let apps = ctx.app_handle().state::<AppManager>();
            protocol::handle_request(&apps, &request)
        })
        .setup(|app| {
            let exe_dir = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.to_path_buf()));
            let app_data = app.path().app_data_dir()?;
            let work_root = workdir::sessions_root(exe_dir.as_deref(), &app_data);
            let apps_root = workdir::apps_root(exe_dir.as_deref(), &app_data);
            let calibrations_root = workdir::calibrations_root(exe_dir.as_deref(), &app_data);
            let resource_dir = app.path().resource_dir().ok();
            app.manage(Controller::with_resource_dir(work_root.clone(), resource_dir));
            app.manage(MeasurementLibrary::new(work_root));
            app.manage(CalibrationLibrary::new(calibrations_root));
            app.manage(AppManager::new(apps_root));
            app.manage(DspRuntime::new());
            app.manage(ScopedFiles::new());
            // Ctrl+C / SIGTERM (a terminal run): end the session first.
            let handle = app.handle().clone();
            if let Some(win) = app.get_webview_window("main") {
                // Force obsidian #0A0A0B on both the native HWND and WebView2 surface
                // before the window is ever revealed so Windows never flashes white.
                let _ = win.set_background_color(Some(tauri::window::Color(10, 10, 11, 255)));
            }
            tauri::async_runtime::spawn(async move {
                stop_signal().await;
                handle.state::<Controller>().shutdown().await;
                handle.exit(0);
            });
            // Safety fallback: always reveal the main window within 3s even if WebView startup is slow.
            let show_handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                if let Some(win) = show_handle.get_webview_window("main")
                    && !win.is_visible().unwrap_or(true)
                {
                    let _ = win.show();
                    let _ = win.set_focus();
                }
            });
            Ok(())
        })
        .on_window_event(|window, event| {
            // Closing during a session: cancel, wait until the source has
            // left the receiver as it was, then close.
            if let tauri::WindowEvent::CloseRequested { api, .. } = event
                && window.state::<Controller>().is_active()
            {
                api.prevent_close();
                let window = window.clone();
                tauri::async_runtime::spawn(async move {
                    window.state::<Controller>().shutdown().await;
                    let _ = window.destroy();
                });
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::discover,
            commands::receiver_volume,
            commands::receiver_speakers,
            commands::capture_devices,
            commands::mic_check,
            commands::start_audyssey,
            commands::start_usb,
            commands::discover_coreelec,
            commands::test_coreelec,
            commands::start_coreelec,
            commands::measure,
            commands::level_step,
            commands::use_level,
            commands::skip_level,
            commands::audyssey_sub_level,
            commands::show_main_window,
            commands::cancel,
            commands::restart,
            commands::delete_position,
            commands::ack_restore,
            commands::release_receiver,
            commands::save,
            commands::session_review,
            commands::load_review,
            commands::load_session_to_workspace,
            commands::load_dir_to_workspace,
            commands::list_library_measurements,
            commands::load_library_measurement,
            commands::update_measurement_meta,
            commands::import_measurement_dir,
            commands::delete_library_measurement,
            commands::list_library_calibrations,
            commands::delete_library_calibration,
            commands::end_session,
            commands::session_view,
            commands::toolkit_info,
            commands::list_apps,
            commands::install_app_url,
            commands::install_app_path,
            commands::link_app_dir,
            commands::check_impulse_update,
            commands::open_external_url,
            commands::check_app_updates,
            commands::refresh_app,
            commands::remove_app,
            commands::set_app_permissions,
            commands::app_bridge_call,
            commands::open_app_window,
            commands::inspect_avr_upload_status,
            commands::inspect_upload_file,
            commands::upload_audyssey,
            commands::upload_dirac,
            commands::probe_minidsp,
            commands::minidsp_status,
            commands::upload_minidsp,
        ])
        .build(tauri::generate_context!())
        .expect("error while building the Impulse app")
        .run(|app, event| {
            // Quit from the app menu / Cmd+Q (macOS) or the last window going
            // away: same as closing the window, end the session first.
            if let RunEvent::ExitRequested { api, .. } = event
                && app.state::<Controller>().is_active()
            {
                api.prevent_exit();
                let app = app.clone();
                tauri::async_runtime::spawn(async move {
                    app.state::<Controller>().shutdown().await;
                    app.exit(0);
                });
            }
        });
}

/// Resolves on Ctrl+C, or on SIGTERM on Unix.
async fn stop_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut term) => {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {}
                    _ = term.recv() => {}
                }
            }
            Err(_) => {
                let _ = tokio::signal::ctrl_c().await;
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}
