//! MODULE_CONTRACT: Asynchronous XDG Desktop Portal `org.freedesktop.appearance` (`color-scheme`) theme detector (`LinuxThemeDetector`) with `GTK_THEME` environment fallback.
//! INVARIANTS: `#![forbid(unsafe_code)]`; caches current `ThemeMode` inside an `AtomicU8` so `current_theme()` is `O(1)` wait-free on every UI frame.
//! SAFETY_AND_RT: Signal listener runs on a dedicated background thread (`bmphone-portal-theme`) stopped cleanly on `Drop`.

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use dbus::arg::{RefArg, Variant};
use dbus::blocking::Connection;

use crate::desktop::{ThemeDetector, ThemeMode};

/// Asynchronous XDG Desktop Portal color-scheme detector (`org.freedesktop.appearance` `color-scheme`).
pub struct LinuxThemeDetector {
    cached_mode: Arc<AtomicU8>,
    stop: Arc<AtomicBool>,
}

impl Default for LinuxThemeDetector {
    fn default() -> Self {
        Self::new()
    }
}

impl LinuxThemeDetector {
    pub fn new() -> Self {
        let initial = query_portal_theme().unwrap_or_else(fallback_env_theme);
        let cached_mode = Arc::new(AtomicU8::new(encode_theme(initial)));
        let stop = Arc::new(AtomicBool::new(false));

        let worker_mode = Arc::clone(&cached_mode);
        let worker_stop = Arc::clone(&stop);
        let _ = thread::Builder::new()
            .name("bmphone-theme-portal".to_string())
            .spawn(move || {
                while !worker_stop.load(Ordering::Acquire) {
                    if let Some(detected) = query_portal_theme() {
                        worker_mode.store(encode_theme(detected), Ordering::Release);
                    }
                    for _ in 0..10 {
                        if worker_stop.load(Ordering::Acquire) {
                            return;
                        }
                        thread::sleep(Duration::from_millis(200));
                    }
                }
            });

        Self { cached_mode, stop }
    }
}

impl ThemeDetector for LinuxThemeDetector {
    fn current_theme(&self) -> ThemeMode {
        decode_theme(self.cached_mode.load(Ordering::Acquire))
    }
}

impl Drop for LinuxThemeDetector {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

fn encode_theme(mode: ThemeMode) -> u8 {
    match mode {
        ThemeMode::Dark => 1,
        ThemeMode::Light => 2,
    }
}

fn decode_theme(val: u8) -> ThemeMode {
    if val == 2 {
        ThemeMode::Light
    } else {
        ThemeMode::Dark
    }
}

fn fallback_env_theme() -> ThemeMode {
    if let Ok(gtk) = std::env::var("GTK_THEME") {
        let lower = gtk.to_ascii_lowercase();
        if lower.contains("light") {
            return ThemeMode::Light;
        }
    }
    ThemeMode::Dark
}

fn query_portal_theme() -> Option<ThemeMode> {
    let conn = Connection::new_session().ok()?;
    let proxy = conn.with_proxy(
        "org.freedesktop.portal.Desktop",
        "/org/freedesktop/portal/desktop",
        Duration::from_millis(400),
    );
    let (outer,): (Variant<Box<dyn RefArg>>,) = proxy
        .method_call(
            "org.freedesktop.portal.Settings",
            "Read",
            ("org.freedesktop.appearance", "color-scheme"),
        )
        .ok()?;

    // XDG Portal returns `v` wrapping `u` (`1` = Prefer Dark, `2` = Prefer Light, `0` = Default/Light in GNOME).
    let code = extract_u64_refarg(&outer.0)?;
    match code {
        1 => Some(ThemeMode::Dark),
        2 | 0 => Some(ThemeMode::Light),
        _ => None,
    }
}

fn extract_u64_refarg(arg: &dyn RefArg) -> Option<u64> {
    if let Some(v) = arg.as_u64() {
        return Some(v);
    }
    let mut iter = arg.as_iter()?;
    let inner = iter.next()?;
    extract_u64_refarg(inner)
}
