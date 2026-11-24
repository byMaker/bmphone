//! MODULE_CONTRACT: Linux desktop binary entrypoint (`bmphone`) wiring single-instance D-Bus activation, `OsKeyringCredentialStore`, `LinuxTrayBackend` (SNI/AppIndicator), `LinuxNotificationBackend`, `LinuxThemeDetector`, `PhoneController`, Linux UI fonts, and re-openable Wayland/X11 `eframe` window sessions for background tray mode.
//! INVARIANTS: `#![forbid(unsafe_code)]`; zero `.unwrap()`/`.expect()` in production paths; closing `[×]` with `close_to_tray` destroys the Wayland/X11 surface cleanly (`0%` background GPU) while keeping SIP/tray/single-instance polling alive to reopen on demand.
//! SAFETY_AND_RT: Main thread drives `eframe::run_native` (`run_and_return`) and background idle sleep; all network, keyring, and D-Bus IPC run asynchronously off the render path.

#![forbid(unsafe_code)]

mod components;
mod theme;
mod ui;
mod visualizer;

/// Compile-time developer diagnostics toggle controlled by `BMPHONE_BUILD_MODE=dev|prod` in root `.env`.
pub const IS_DEV_MODE: bool = cfg!(bmphone_dev_mode);

use std::env;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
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

struct EframeWindowShell {
    app: Arc<Mutex<BmphoneApp>>,
}

impl eframe::App for EframeWindowShell {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0, 0.0, 0.0, 0.0]
    }

    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        if let Ok(mut app) = self.app.lock() {
            eframe::App::update(&mut *app, ctx, frame);
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("bmphone {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }
    if args.iter().any(|a| a == "--help" || a == "-h") {
        let usage = if IS_DEV_MODE {
            "Usage: bmphone [--headless-check | --aec-dump | --version | sip:<target>]"
        } else {
            "Usage: bmphone [--headless-check | --version | sip:<target>]"
        };
        println!("bmphone {}\n{usage}", env!("CARGO_PKG_VERSION"));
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

    let mut controller = match PhoneController::boot(deps) {
        Ok(c) => c,
        Err(err) => {
            eprintln!("bmphone startup error: {err}");
            return ExitCode::FAILURE;
        }
    };
    if IS_DEV_MODE && args.iter().any(|a| a == "--aec-dump") {
        let _ = controller.handle_command(UiCommand::SetAecDumpAuto { enabled: true });
    }

    let theme_detector = Arc::new(LinuxThemeDetector::new());
    let system_fonts = load_linux_ui_fonts();
    let window_icon = Arc::new(theme::build_window_icon());
    let shared_app = Arc::new(Mutex::new(BmphoneApp::new(
        controller,
        theme_detector,
        single_instance,
    )));

    loop {
        let (logical_size, scale) = match shared_app.lock() {
            Ok(guard) => {
                if guard.should_quit() {
                    break;
                }
                guard.viewport_geometry()
            }
            Err(_) => return ExitCode::FAILURE,
        };

        let viewport = egui::ViewportBuilder::default()
            .with_title("bmphone")
            .with_app_id("bmphone")
            .with_decorations(false)
            .with_transparent(true)
            .with_resizable(true)
            .with_inner_size([logical_size.x * scale, logical_size.y * scale])
            .with_min_inner_size([384.0 * scale, 560.0 * scale])
            .with_max_inner_size([840.0 * scale, 1280.0 * scale])
            .with_icon(Arc::clone(&window_icon));

        let fonts_for_session = system_fonts.clone();
        let app_for_session = Arc::clone(&shared_app);

        // Run each window session on its own dedicated thread with `with_any_thread(true)` and
        // non-blocking `vsync: false`. When the window closes (`[×]`), the thread exits and drops
        // `eframe`'s thread-local `EventLoop`, closing the Wayland/X11 display socket FD in the OS
        // kernel immediately so GNOME Shell / X11 unmaps the surface with zero hang.
        let gui_join = thread::Builder::new()
            .name("bmphone-gui-window".to_string())
            .spawn(move || -> Result<(), String> {
                let native_options = eframe::NativeOptions {
                    viewport,
                    vsync: false,
                    run_and_return: true,
                    event_loop_builder: Some(Box::new(|builder| {
                        winit::platform::wayland::EventLoopBuilderExtWayland::with_any_thread(
                            builder, true,
                        );
                        winit::platform::x11::EventLoopBuilderExtX11::with_any_thread(
                            builder, true,
                        );
                    })),
                    ..Default::default()
                };

                let stop_heartbeat = Arc::new(AtomicBool::new(false));
                let stop_hb_worker = Arc::clone(&stop_heartbeat);

                let res = eframe::run_native(
                    "bmphone",
                    native_options,
                    Box::new(move |cc| {
                        theme::install_ui_fonts(&cc.egui_ctx, fonts_for_session);
                        if let Ok(mut app) = app_for_session.lock() {
                            app.prepare_for_window(&cc.egui_ctx);
                        }

                        let egui_ctx = cc.egui_ctx.clone();
                        let _ = thread::Builder::new()
                            .name("bmphone-ui-heartbeat".to_string())
                            .spawn(move || {
                                while !stop_hb_worker.load(Ordering::Acquire) {
                                    thread::sleep(Duration::from_millis(250));
                                    if !stop_hb_worker.load(Ordering::Acquire) {
                                        egui_ctx.request_repaint();
                                    }
                                }
                            });

                        Ok(Box::new(EframeWindowShell {
                            app: app_for_session,
                        }))
                    }),
                );

                stop_heartbeat.store(true, Ordering::Release);
                res.map_err(|e| e.to_string())
            });

        match gui_join {
            Ok(handle) => match handle.join() {
                Ok(Ok(())) => {}
                Ok(Err(err)) => {
                    eprintln!("bmphone GUI error: {err}");
                    return ExitCode::FAILURE;
                }
                Err(_) => {
                    eprintln!("bmphone GUI thread panicked");
                    return ExitCode::FAILURE;
                }
            },
            Err(err) => {
                eprintln!("bmphone error spawning GUI thread: {err}");
                return ExitCode::FAILURE;
            }
        }

        let already_quitting = match shared_app.lock() {
            Ok(guard) => guard.should_quit(),
            Err(_) => true,
        };
        if already_quitting {
            break;
        }

        // Window closed with `close_to_tray == true`: stay alive in background until tray `Show`,
        // GNOME Dash launch (`SingleInstance`), incoming SIP call, or tray `Quit`.
        loop {
            thread::sleep(Duration::from_millis(40));
            let wake_or_quit = match shared_app.lock() {
                Ok(mut app) => app.poll_while_hidden(),
                Err(_) => return ExitCode::FAILURE,
            };
            if wake_or_quit {
                break;
            }
        }
    }

    ExitCode::SUCCESS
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
