//! MODULE_CONTRACT: Linux desktop binary entrypoint (`bmphone`) wiring CLI options, signal handling, single-instance D-Bus activation, `OsKeyringCredentialStore`, `LinuxTrayBackend` (SNI/AppIndicator), `LinuxNotificationBackend`, `LinuxThemeDetector`, `PhoneController`, Linux UI fonts, and re-openable Wayland/X11 `eframe` window sessions.
//! INVARIANTS: `#![forbid(unsafe_code)]`; zero `.unwrap()`/`.expect()` in production paths; silent on `stdout` by default (`--version`/`--help` write to `stdout`), errors/requested diagnostics go to `stderr`; closing `[×]` with `close_to_tray` destroys the Wayland/X11 surface cleanly (`0%` background GPU) while keeping SIP/tray/single-instance/signal polling alive.
//! SAFETY_AND_RT: Main thread owns `eframe`'s single reusable thread-local `EventLoop` across `run_and_return` window sessions and background tray polling; all network, keyring, and D-Bus IPC run asynchronously off the render path.

#![forbid(unsafe_code)]

mod components;
mod theme;
mod ui;
mod visualizer;
mod window_platform;

/// Compile-time developer diagnostics toggle controlled by `BMPHONE_BUILD_MODE=dev|prod` in root `.env`.
pub const IS_DEV_MODE: bool = cfg!(bmphone_dev_mode);

use std::env;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const MIN_FRAME_INTERVAL: Duration = Duration::from_millis(16);

use bmphone_core::{
    acquire_or_forward_single_instance, bmsip_version, ensure_user_desktop_integration,
    install_termination_handler, load_linux_ui_fonts, parse_env_log_level,
    request_quit_running_instance, AppLogBuffer, AppPaths, AudioEngineSettings, AudioRuntime,
    ControllerDeps, LinuxFileDialogBackend, LinuxNotificationBackend, LinuxThemeDetector,
    LinuxTrayBackend, LogLevel, NoopNotificationBackend, NoopTrayBackend, OsKeyringCredentialStore,
    PhoneController, SingleFocusAudioHub, SingleInstanceOutcome, StorageManager, UiCommand,
};

use crate::ui::BmphoneApp;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct CliOptions {
    verbose: bool,
    quiet: bool,
    replace: bool,
    quit_running: bool,
    headless_check: bool,
    aec_dump: bool,
    dial_uri: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum CliAction {
    Help,
    Version,
    Run(CliOptions),
}

fn is_supported_dial_uri(arg: &str) -> bool {
    let lower = arg.trim().to_ascii_lowercase();
    lower.starts_with("sip:") || lower.starts_with("sips:") || lower.starts_with("tel:")
}

fn parse_cli_args(args: &[String], dev_mode: bool) -> Result<CliAction, String> {
    let mut opts = CliOptions::default();
    for raw in args {
        match raw.as_str() {
            "-h" | "--help" => return Ok(CliAction::Help),
            "-V" | "--version" => return Ok(CliAction::Version),
            "-v" | "--verbose" => opts.verbose = true,
            "-q" | "--quiet" => opts.quiet = true,
            "--replace" => opts.replace = true,
            "--quit" => opts.quit_running = true,
            "--headless-check" => opts.headless_check = true,
            "--aec-dump" if dev_mode => opts.aec_dump = true,
            "--" => {}
            arg if arg.starts_with('-') => {
                return Err(format!("unrecognized option '{arg}'"));
            }
            arg if is_supported_dial_uri(arg) => {
                if opts.dial_uri.is_some() {
                    return Err(format!("unexpected extra URI argument '{arg}'"));
                }
                opts.dial_uri = Some(arg.trim().to_string());
            }
            arg => {
                return Err(format!("unexpected argument '{arg}'"));
            }
        }
    }
    Ok(CliAction::Run(opts))
}

fn print_version() {
    println!(
        "bmphone {} (bmsip {})",
        env!("CARGO_PKG_VERSION"),
        bmsip_version()
    );
    println!("License: AGPL-3.0-only <https://github.com/byMaker/bmphone>");
}

fn print_help(dev_mode: bool) {
    let dev_flag = if dev_mode {
        "      --aec-dump          Record 5-WAV + meta.json AEC diagnostic dumps (dev build)\n"
    } else {
        ""
    };
    println!(
        "bmphone {} (bmsip {})
Minimalist Linux desktop SIP & SRTP softphone

USAGE:
    bmphone [OPTIONS] [URI]

ARGUMENTS:
    [URI]                 Dial sip:, sips:, or tel: URI (opens/reuses active instance)

OPTIONS:
    -v, --verbose         Mirror redacted SIP, MWI, and audio logs to stderr
    -q, --quiet           Suppress all console output (including errors)
        --replace         Stop any background instance before starting a new one
        --quit            Gracefully unregister and stop a running background instance
        --headless-check  Initialize storage/controllers without opening GUI and exit
{dev_flag}    -V, --version         Print version information and exit
    -h, --help            Print this help message and exit

ENVIRONMENT:
    BMPHONE_LOG           Console log level: error (default), warn, info, off
    NO_COLOR              Disable ANSI colors on terminal stderr output",
        env!("CARGO_PKG_VERSION"),
        bmsip_version()
    );
}

fn resolve_console_log_level(opts: &CliOptions) -> Option<LogLevel> {
    if opts.quiet {
        return None;
    }
    if opts.verbose {
        return Some(LogLevel::Info);
    }
    if let Ok(env_val) = env::var("BMPHONE_LOG") {
        if let Some(parsed) = parse_env_log_level(&env_val) {
            return parsed;
        }
    }
    Some(LogLevel::Error)
}

struct EframeWindowShell {
    app: Arc<Mutex<BmphoneApp>>,
    term_flag: Arc<AtomicBool>,
    transparent: bool,
    last_paint_at: Option<Instant>,
}

impl eframe::App for EframeWindowShell {
    fn clear_color(&self, visuals: &egui::Visuals) -> [f32; 4] {
        if self.transparent {
            [0.0, 0.0, 0.0, 0.0]
        } else {
            visuals.panel_fill.to_normalized_gamma_f32()
        }
    }

    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        if !self.term_flag.load(Ordering::Acquire) {
            if let Some(prev) = self.last_paint_at {
                let elapsed = prev.elapsed();
                if elapsed < MIN_FRAME_INTERVAL {
                    thread::sleep(MIN_FRAME_INTERVAL - elapsed);
                }
            }
            self.last_paint_at = Some(Instant::now());
        }
        if let Ok(mut app) = self.app.lock() {
            if self.term_flag.load(Ordering::Acquire) && !app.should_quit() {
                app.request_graceful_quit();
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                ctx.request_repaint();
                return;
            }
            eframe::App::update(&mut *app, ctx, frame);
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let opts = match parse_cli_args(&args, IS_DEV_MODE) {
        Ok(CliAction::Version) => {
            print_version();
            return ExitCode::SUCCESS;
        }
        Ok(CliAction::Help) => {
            print_help(IS_DEV_MODE);
            return ExitCode::SUCCESS;
        }
        Ok(CliAction::Run(opts)) => opts,
        Err(err) => {
            eprintln!("bmphone: {err}\nTry 'bmphone --help' for more information.");
            return ExitCode::from(2);
        }
    };

    if opts.quit_running {
        let stopped = request_quit_running_instance(Duration::from_millis(3_000));
        if !opts.quiet {
            if stopped {
                eprintln!("bmphone: stopped running instance.");
            } else {
                eprintln!("bmphone: no running instance found.");
            }
        }
        return ExitCode::SUCCESS;
    }

    let Some(paths) = AppPaths::discover() else {
        if !opts.quiet {
            eprintln!("bmphone error: unable to resolve user XDG configuration/data directories");
        }
        return ExitCode::FAILURE;
    };

    if opts.headless_check {
        return run_headless_check(&paths, opts.quiet);
    }

    if opts.replace {
        let replaced = request_quit_running_instance(Duration::from_millis(3_000));
        if replaced && !opts.quiet {
            eprintln!("bmphone: stopped previous background instance.");
        }
    }

    let single_instance = match acquire_or_forward_single_instance(opts.dial_uri.as_deref()) {
        SingleInstanceOutcome::Primary(handle) => handle,
        SingleInstanceOutcome::ForwardedToExisting => {
            if !opts.quiet {
                if let Some(ref uri) = opts.dial_uri {
                    eprintln!("bmphone: forwarded '{uri}' to running instance.");
                } else {
                    eprintln!(
                        "bmphone: already running; activated existing window (use --replace to restart or --quit to stop)."
                    );
                }
            }
            return ExitCode::SUCCESS;
        }
        SingleInstanceOutcome::ExistingUnreachable(err) => {
            if !opts.quiet {
                eprintln!(
                    "bmphone error: another bmphone instance owns the session bus name, but failed to respond ({err}); use --replace to restart it."
                );
            }
            return ExitCode::FAILURE;
        }
    };

    let console_level = resolve_console_log_level(&opts);
    let logs = Arc::new(AppLogBuffer::default());
    logs.set_console_mirror(console_level);
    if console_level == Some(LogLevel::Info) {
        logs.push(
            LogLevel::Info,
            "APP",
            format!(
                "Starting bmphone {} (bmsip {}, config={})",
                env!("CARGO_PKG_VERSION"),
                bmsip_version(),
                paths.config_dir.display()
            ),
        );
    }

    let term_flag = install_termination_handler();
    let audio_hub = Arc::new(SingleFocusAudioHub::new());
    let audio_runtime = AudioRuntime::spawn(Arc::clone(&audio_hub), AudioEngineSettings::default());
    let deps = ControllerDeps {
        storage: StorageManager::new(&paths.config_dir, &paths.data_dir),
        credentials: Arc::new(OsKeyringCredentialStore::default()),
        logs: Arc::clone(&logs),
        audio_hub,
        audio_runtime: Some(audio_runtime),
        tray: Arc::new(LinuxTrayBackend::new()),
        notifications: Arc::new(LinuxNotificationBackend::new()),
        bind_ip: PhoneController::default_bind_ip(),
    };

    let mut controller = match PhoneController::boot(deps) {
        Ok(c) => c,
        Err(err) => {
            if !opts.quiet {
                eprintln!("bmphone startup error: {err}");
            }
            return ExitCode::FAILURE;
        }
    };
    if IS_DEV_MODE && opts.aec_dump {
        let _ = controller.handle_command(UiCommand::SetAecDumpAuto { enabled: true });
    }

    let theme_detector = Arc::new(LinuxThemeDetector::new());
    let file_dialogs = Arc::new(LinuxFileDialogBackend);
    ensure_user_desktop_integration();
    let system_fonts = load_linux_ui_fonts();
    let window_icon = Arc::new(theme::build_window_icon());
    let shared_app = Arc::new(Mutex::new(BmphoneApp::new(
        controller,
        theme_detector,
        file_dialogs,
        single_instance,
    )));

    loop {
        if term_flag.load(Ordering::Acquire) {
            if let Ok(mut app) = shared_app.lock() {
                if !app.should_quit() {
                    app.request_graceful_quit();
                }
            }
            break;
        }

        let (logical_size, scale) = match shared_app.lock() {
            Ok(guard) => {
                if guard.should_quit() {
                    break;
                }
                guard.viewport_geometry()
            }
            Err(_) => return ExitCode::FAILURE,
        };

        let rounded_window = window_platform::supports_transparent_rounded_window();

        let viewport = egui::ViewportBuilder::default()
            .with_title("bmphone")
            .with_app_id("bmphone")
            .with_decorations(false)
            .with_transparent(rounded_window)
            .with_resizable(true)
            .with_inner_size([logical_size.x * scale, logical_size.y * scale])
            .with_min_inner_size([
                theme::MIN_WINDOW_SIZE[0] * scale,
                theme::MIN_WINDOW_SIZE[1] * scale,
            ])
            .with_max_inner_size([
                theme::MAX_WINDOW_SIZE[0] * scale,
                theme::MAX_WINDOW_SIZE[1] * scale,
            ])
            .with_icon(Arc::clone(&window_icon));

        let fonts_for_session = system_fonts.clone();
        let app_for_session = Arc::clone(&shared_app);
        let term_for_shell = Arc::clone(&term_flag);
        let term_for_hb = Arc::clone(&term_flag);
        let session_started = Arc::new(AtomicBool::new(false));
        let session_started_for_cc = Arc::clone(&session_started);

        // Run `eframe` on the main thread with `run_and_return: true`: `eframe` caches one
        // `thread_local! EventLoop` (satisfying `winit`'s one-EventLoop-per-process invariant)
        // while `GlowWinitApp::save_and_destroy` + `run_on_demand`'s roundtrip cleanly unmap
        // and destroy the Wayland/X11 window on each hide-to-tray cycle.
        let native_options = eframe::NativeOptions {
            viewport,
            vsync: false,
            run_and_return: true,
            ..Default::default()
        };

        let stop_heartbeat = Arc::new(AtomicBool::new(false));
        let stop_hb_worker = Arc::clone(&stop_heartbeat);
        let app_for_hb = Arc::clone(&app_for_session);
        let hb_join: Arc<Mutex<Option<thread::JoinHandle<()>>>> = Arc::new(Mutex::new(None));
        let hb_join_slot = Arc::clone(&hb_join);

        let res = eframe::run_native(
            "bmphone",
            native_options,
            Box::new(move |cc| {
                session_started_for_cc.store(true, Ordering::Release);
                theme::install_ui_fonts(&cc.egui_ctx, fonts_for_session);
                if let Ok(mut app) = app_for_session.lock() {
                    app.prepare_for_window(&cc.egui_ctx, rounded_window);
                }

                let egui_ctx = cc.egui_ctx.clone();
                if let Ok(handle) = thread::Builder::new()
                    .name("bmphone-ui-heartbeat".to_string())
                    .spawn(move || {
                        let mut stalled_quit_ticks = 0u8;
                        while !stop_hb_worker.load(Ordering::Acquire) {
                            for _ in 0..5 {
                                if stop_hb_worker.load(Ordering::Acquire) {
                                    return;
                                }
                                thread::sleep(Duration::from_millis(17));
                            }
                            if stop_hb_worker.load(Ordering::Acquire) {
                                break;
                            }
                            let mut needs_repaint = false;
                            let mut stalled_wake = false;
                            let mut stalled_quit = false;
                            if let Ok(mut app) = app_for_hb.lock() {
                                if app.last_frame_tick_elapsed() >= Duration::from_millis(80) {
                                    if term_for_hb.load(Ordering::Acquire) && !app.should_quit() {
                                        app.request_graceful_quit();
                                    }
                                    let (active, wake, should_quit) =
                                        app.poll_background_heartbeat();
                                    needs_repaint = active;
                                    stalled_wake = wake;
                                    stalled_quit = should_quit;
                                } else {
                                    stalled_quit_ticks = 0;
                                }
                            }
                            if stalled_quit {
                                stalled_quit_ticks = stalled_quit_ticks.saturating_add(1);
                                egui_ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                                egui_ctx.request_repaint();
                                if stalled_quit_ticks >= 2 {
                                    std::process::exit(0);
                                }
                            } else if stalled_wake {
                                egui_ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                                egui_ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                                egui_ctx.send_viewport_cmd(
                                    egui::ViewportCommand::RequestUserAttention(
                                        egui::UserAttentionType::Informational,
                                    ),
                                );
                                egui_ctx.request_repaint();
                            } else if term_for_hb.load(Ordering::Acquire) || needs_repaint {
                                egui_ctx.request_repaint();
                            }
                        }
                    })
                {
                    if let Ok(mut slot) = hb_join_slot.lock() {
                        *slot = Some(handle);
                    }
                }

                Ok(Box::new(EframeWindowShell {
                    app: app_for_session,
                    term_flag: term_for_shell,
                    transparent: rounded_window,
                    last_paint_at: None,
                }))
            }),
        );

        stop_heartbeat.store(true, Ordering::Release);
        if let Ok(mut slot) = hb_join.lock() {
            if let Some(handle) = slot.take() {
                let _ = handle.join();
            }
        }

        if let Err(err) = res {
            let err_text = err.to_string();
            let is_benign_x11_teardown = session_started.load(Ordering::Acquire)
                && (err_text.contains("GLXBadWindow")
                    || err_text.contains("BadWindow")
                    || err_text.contains("BadDrawable"));
            if is_benign_x11_teardown {
                logs.push(
                    LogLevel::Warn,
                    "UI",
                    format!("Ignored X11 window teardown sync error: {err_text}"),
                );
            } else {
                if !opts.quiet {
                    eprintln!("bmphone GUI error: {err}");
                }
                return ExitCode::FAILURE;
            }
        }

        let already_quitting = term_flag.load(Ordering::Acquire)
            || match shared_app.lock() {
                Ok(mut guard) => {
                    if term_flag.load(Ordering::Acquire) && !guard.should_quit() {
                        guard.request_graceful_quit();
                    }
                    guard.should_quit()
                }
                Err(_) => true,
            };
        if already_quitting {
            break;
        }

        let reopen_now = match shared_app.lock() {
            Ok(mut guard) => guard.take_reopen_immediately(),
            Err(_) => false,
        };
        if reopen_now {
            continue;
        }

        if window_platform::is_wayland_session() {
            flush_closed_wayland_window();
        }

        // Window closed with `close_to_tray == true`: stay alive in background until tray `Show`,
        // GNOME Dash launch (`SingleInstance`), incoming SIP call, `--quit`, or SIGINT/SIGTERM.
        loop {
            if term_flag.load(Ordering::Acquire) {
                if let Ok(mut app) = shared_app.lock() {
                    if !app.should_quit() {
                        app.request_graceful_quit();
                    }
                }
                break;
            }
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

    if term_flag.load(Ordering::Acquire) && console_level == Some(LogLevel::Info) {
        logs.push(
            LogLevel::Info,
            "APP",
            "Received termination signal; SIP shutdown complete",
        );
    }

    ExitCode::SUCCESS
}

/// Drives a single non-rendering init/abort pass on `eframe`'s cached main-thread Wayland
/// `EventLoop` so `winit`'s `StartCause::Init` `single_iteration` processes `window_requests.closed`
/// (`xdg_toplevel.destroy` + `wl_surface.destroy` for the just-closed window) and `run_on_demand`
/// flushes the compositor via `roundtrip()` without ever calling `swap_buffers()` (keeping the
/// temporary viewport unmapped on Wayland).
fn flush_closed_wayland_window() {
    let park_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("bmphone")
            .with_app_id("bmphone")
            .with_visible(false)
            .with_decorations(false)
            .with_transparent(true)
            .with_inner_size([1.0, 1.0]),
        vsync: false,
        run_and_return: true,
        ..Default::default()
    };
    let _ = eframe::run_native(
        "bmphone",
        park_options,
        Box::new(|_cc| Err("wayland-park-flush".into())),
    );
}

fn run_headless_check(paths: &AppPaths, quiet: bool) -> ExitCode {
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
            if !quiet {
                eprintln!("bmphone startup error: {err}");
            }
            return ExitCode::FAILURE;
        }
    };

    controller.tick();
    let snap = controller.snapshot();
    if !quiet {
        println!(
            "bmphone {} initialized (accounts={}, contacts={}, recents={}, visualizer={})",
            env!("CARGO_PKG_VERSION"),
            snap.accounts.len(),
            snap.contacts.len(),
            snap.recents.len(),
            snap.preferences.audio.visualizer.style.label(),
        );
    }
    let _ = controller.handle_command(UiCommand::Shutdown);
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vec_args(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn cli_parser_supports_standard_flags_and_rejects_unknown_options() {
        assert_eq!(
            parse_cli_args(&vec_args(&["--help"]), false).unwrap(),
            CliAction::Help
        );
        assert_eq!(
            parse_cli_args(&vec_args(&["-V"]), false).unwrap(),
            CliAction::Version
        );
        assert_eq!(
            parse_cli_args(&vec_args(&["-v", "--replace", "sip:1001@asterisk"]), false).unwrap(),
            CliAction::Run(CliOptions {
                verbose: true,
                replace: true,
                dial_uri: Some("sip:1001@asterisk".to_string()),
                ..CliOptions::default()
            })
        );
        assert_eq!(
            parse_cli_args(&vec_args(&["--quit", "-q"]), false).unwrap(),
            CliAction::Run(CliOptions {
                quit_running: true,
                quiet: true,
                ..CliOptions::default()
            })
        );
        assert!(parse_cli_args(&vec_args(&["--aec-dump"]), false).is_err());
        assert!(parse_cli_args(&vec_args(&["--aec-dump"]), true).is_ok());
        assert!(parse_cli_args(&vec_args(&["--unknown-flag"]), true).is_err());
        assert!(parse_cli_args(&vec_args(&["not-a-uri"]), true).is_err());
    }
}
