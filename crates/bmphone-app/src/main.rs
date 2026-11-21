//! MODULE_CONTRACT: Linux desktop binary entrypoint (`bmphone`) initializing `AppPaths`, `StorageManager`, `OsKeyringCredentialStore`, and `PhoneController` (Stage 1 headless foundation; Stage 2 mounts the Ubuntu GNOME `eframe`/`egui` window).
//! INVARIANTS: `#![forbid(unsafe_code)]`; zero `.unwrap()`/`.expect()` in production execution; graceful exit codes on CLI inspection flags (`--version`, `--headless-check`).
//! SAFETY_AND_RT: Startup initialization runs on the main process thread prior to audio/UI loops.

#![forbid(unsafe_code)]

use std::env;
use std::process::ExitCode;
use std::sync::Arc;

use bmphone_core::{
    AppLogBuffer, AppPaths, ControllerDeps, NoopNotificationBackend, NoopTrayBackend,
    OsKeyringCredentialStore, PhoneController, StorageManager, UiCommand,
};

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("bmphone {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!(
            "bmphone {}\nUsage: bmphone [--headless-check | --version]",
            env!("CARGO_PKG_VERSION")
        );
        return ExitCode::SUCCESS;
    }

    let Some(paths) = AppPaths::discover() else {
        eprintln!("bmphone error: unable to resolve user XDG configuration/data directories");
        return ExitCode::FAILURE;
    };

    let deps = ControllerDeps {
        storage: StorageManager::new(&paths.config_dir, &paths.data_dir),
        credentials: Arc::new(OsKeyringCredentialStore::default()),
        logs: Arc::new(AppLogBuffer::default()),
        audio_hub: Arc::new(bmphone_core::SingleFocusAudioHub::new()),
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
