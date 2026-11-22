//! MODULE_CONTRACT: Linux desktop binary entrypoint (`bmphone`) wiring single-instance D-Bus activation, `OsKeyringCredentialStore`, `LinuxTrayBackend` (SNI/AppIndicator), `LinuxNotificationBackend`, `LinuxThemeDetector`, `PhoneController`, Linux UI fonts, and the frameless rounded Ubuntu GNOME `eframe` window.
//! INVARIANTS: `#![forbid(unsafe_code)]`; zero `.unwrap()`/`.expect()` in production paths; background repaint heartbeat keeps SIP/tray/notification polling responsive even when the window is hidden on Wayland.
//! SAFETY_AND_RT: Main thread drives `eframe::run_native`; all network, keyring, and D-Bus IPC run asynchronously off the render path.

#![forbid(unsafe_code)]

mod components;
mod theme;
mod ui;
mod visualizer;

use std::env;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use bmphone_core::{
    acquire_or_forward_single_instance, load_linux_ui_fonts, AppLogBuffer, AppPaths,
    AudioEngineSettings, AudioRuntime, ControllerDeps, LinuxNotificationBackend,
    LinuxThemeDetector, LinuxTrayBackend, NoopNotificationBackend, NoopTrayBackend,
    OsKeyringCredentialStore, PhoneController, SingleFocusAudioHub, SingleInstanceOutcome,
    StorageManager, UiCommand,
};

use crate::ui::BmphoneApp;

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("bmphone {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!(
            "bmphone {}\nUsage: bmphone [--headless-check | --version | sip:<target>]",
            env!("CARGO_PKG_VERSION")
        );
        return ExitCode::SUCCESS;
    }

    let Some(paths) = AppPaths::discover() else {
        eprintln!("bmphone error: unable to resolve user XDG configuration/data directories");
        return ExitCode::FAILURE;
    };

    if args.iter().any(|a| a == "--headless-check") {
        return run_headless_check(&paths);
    }

    let initial_sip_uri = args.iter().find(|a| {
        let lower = a.to_ascii_lowercase();
        lower.starts_with("sip:") || lower.starts_with("sips:") || lower.starts_with("tel:")
    });

    let single_instance =
        match acquire_or_forward_single_instance(initial_sip_uri.map(String::as_str)) {
            SingleInstanceOutcome::Primary(handle) => handle,
            SingleInstanceOutcome::ForwardedToExisting => {
                return ExitCode::SUCCESS;
            }
        };

    let audio_hub = Arc::new(SingleFocusAudioHub::new());
    let audio_runtime = AudioRuntime::spawn(Arc::clone(&audio_hub), AudioEngineSettings::default());
    let deps = ControllerDeps {
        storage: StorageManager::new(&paths.config_dir, &paths.data_dir),
        credentials: Arc::new(OsKeyringCredentialStore::default()),
        logs: Arc::new(AppLogBuffer::default()),
        audio_hub,
        audio_runtime: Some(audio_runtime),
        tray: Arc::new(LinuxTrayBackend::new()),
        notifications: Arc::new(LinuxNotificationBackend::new()),
        bind_ip: PhoneController::default_bind_ip(),
    };

    let controller = match PhoneController::boot(deps) {
        Ok(c) => c,
        Err(err) => {
            eprintln!("bmphone startup error: {err}");
            return ExitCode::FAILURE;
        }
    };

    let boot_scale = controller
        .snapshot()
        .preferences
        .ui_scale
        .clamp(bmphone_core::MIN_UI_SCALE, bmphone_core::MAX_UI_SCALE);

    let theme_detector = Arc::new(LinuxThemeDetector::new());
    let system_fonts = load_linux_ui_fonts();

    let viewport = egui::ViewportBuilder::default()
        .with_title("bmphone")
        .with_app_id("bmphone")
        .with_decorations(false)
        .with_transparent(true)
        .with_resizable(true)
        .with_inner_size([420.0 * boot_scale, 640.0 * boot_scale])
        .with_min_inner_size([384.0 * boot_scale, 560.0 * boot_scale])
        .with_max_inner_size([840.0 * boot_scale, 1280.0 * boot_scale])
        .with_icon(Arc::new(theme::build_window_icon()));

    let native_options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    let stop_heartbeat = Arc::new(AtomicBool::new(false));
    let stop_hb_worker = Arc::clone(&stop_heartbeat);

    let res = eframe::run_native(
        "bmphone",
        native_options,
        Box::new(move |cc| {
            theme::install_ui_fonts(&cc.egui_ctx, system_fonts);
            cc.egui_ctx.set_zoom_factor(boot_scale);

            let egui_ctx = cc.egui_ctx.clone();
            let _ = thread::Builder::new()
                .name("bmphone-ui-heartbeat".to_string())
                .spawn(move || {
                    while !stop_hb_worker.load(Ordering::Acquire) {
                        thread::sleep(Duration::from_millis(250));
                        egui_ctx.request_repaint();
                    }
                });

            Ok(Box::new(BmphoneApp::new(
                &cc.egui_ctx,
                controller,
                theme_detector,
                single_instance,
            )))
        }),
    );

    stop_heartbeat.store(true, Ordering::Release);
    match res {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("bmphone GUI error: {err}");
            ExitCode::FAILURE
        }
    }
}

fn run_headless_check(paths: &AppPaths) -> ExitCode {
    let deps = ControllerDeps {
        storage: StorageManager::new(&paths.config_dir, &paths.data_dir),
        credentials: Arc::new(OsKeyringCredentialStore::default()),
        logs: Arc::new(AppLogBuffer::default()),
        audio_hub: Arc::new(SingleFocusAudioHub::new()),
        audio_runtime: None,
        tray: Arc::new(NoopTrayBackend),
        notifications: Arc::new(NoopNotificationBackend),
        bind_ip: PhoneController::default_bind_ip(),
    };

    let mut controller = match PhoneController::boot(deps) {
        Ok(c) => c,
        Err(err) => {
            eprintln!("bmphone startup error: {err}");
            return ExitCode::FAILURE;
        }
    };

    controller.tick();
    let snap = controller.snapshot();
    println!(
        "bmphone {} initialized (accounts={}, contacts={}, recents={}, visualizer={})",
        env!("CARGO_PKG_VERSION"),
        snap.accounts.len(),
        snap.contacts.len(),
        snap.recents.len(),
        snap.preferences.audio.visualizer.style.label(),
    );
    let _ = controller.handle_command(UiCommand::Shutdown);
    ExitCode::SUCCESS
}
