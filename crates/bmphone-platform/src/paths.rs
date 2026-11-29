//! MODULE_CONTRACT: Portable application directory resolution (`AppPaths`) and optional GNOME/freedesktop user desktop entry integration (`ensure_user_desktop_integration`).
//! INVARIANTS: Uses `std::path::PathBuf` exclusively; respects `XDG_DATA_HOME`; never overwrites a system-installed `/usr/share/applications/bmphone.desktop`.
//! SAFETY_AND_RT: Pure path construction and synchronous startup-only check; never invoked on render or audio threads.

use std::path::{Path, PathBuf};
use std::process::Command;

use directories::{BaseDirs, ProjectDirs};

use crate::icon::APP_ICON_SQUIRCLE_SVG;

/// Resolved configuration, data, and cache directories for `bmphone`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppPaths {
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
    pub cache_dir: PathBuf,
}

impl AppPaths {
    /// Resolves standard user directories (`~/.config/bmphone`, `~/.local/share/bmphone`, `~/.cache/bmphone` on Linux).
    pub fn discover() -> Option<Self> {
        let proj = ProjectDirs::from("com", "bymaker", "bmphone")?;
        Some(Self {
            config_dir: proj.config_dir().to_path_buf(),
            data_dir: proj.data_dir().to_path_buf(),
            cache_dir: proj.cache_dir().to_path_buf(),
        })
    }

    /// Constructs isolated paths under `base` for deterministic tests or portable runs.
    pub fn under_root(base: impl Into<PathBuf>) -> Self {
        let base = base.into();
        Self {
            config_dir: base.join("config"),
            data_dir: base.join("data"),
            cache_dir: base.join("cache"),
        }
    }
}

/// Ensures `~/.local/share/icons/hicolor/scalable/apps/bmphone.svg` and (if no system-wide desktop entry exists)
/// `~/.local/share/applications/bmphone.desktop` exist so Wayland compositors (GNOME Dock, `Alt+Tab`) match `app_id="bmphone"`.
pub fn ensure_user_desktop_integration() {
    let system_desktop = Path::new("/usr/share/applications/bmphone.desktop");
    let system_icon = Path::new("/usr/share/icons/hicolor/scalable/apps/bmphone.svg");
    if system_desktop.exists() && system_icon.exists() {
        return;
    }

    let Some(base_dirs) = BaseDirs::new() else {
        return;
    };
    let data_local = base_dirs.data_local_dir();

    let icon_theme_root = data_local.join("icons").join("hicolor");
    let svg_path = icon_theme_root
        .join("scalable")
        .join("apps")
        .join("bmphone.svg");

    let mut updated_any = false;
    if write_if_changed(&svg_path, APP_ICON_SQUIRCLE_SVG) {
        updated_any = true;
    }

    let apps_dir = data_local.join("applications");
    if !system_desktop.exists() {
        if let Ok(exe_path) = std::env::current_exe() {
            if let Some(exe_str) = exe_path.to_str() {
                let desktop_content = build_desktop_entry(exe_str);
                let desktop_path = apps_dir.join("bmphone.desktop");
                if write_if_changed(&desktop_path, &desktop_content) {
                    updated_any = true;
                }
            }
        }
    }

    if updated_any {
        let _ = Command::new("gtk-update-icon-cache")
            .args(["-f", "-t"])
            .arg(&icon_theme_root)
            .output();
        let _ = Command::new("update-desktop-database")
            .arg(&apps_dir)
            .output();
    }
}

fn build_desktop_entry(exe_path: &str) -> String {
    let escaped_exec = exe_path.replace('"', "\\\"");
    format!(
        "[Desktop Entry]\n\
Type=Application\n\
Version=1.5\n\
Name=bmphone\n\
GenericName=SIP Softphone\n\
Comment=Minimalist Linux desktop SIP & SRTP softphone\n\
Exec=\"{escaped_exec}\" %u\n\
Icon=bmphone\n\
Terminal=false\n\
Categories=Network;Telephony;AudioVideo;\n\
StartupWMClass=bmphone\n\
StartupNotify=true\n\
MimeType=x-scheme-handler/sip;x-scheme-handler/sips;x-scheme-handler/tel;\n"
    )
}

fn write_if_changed(path: &Path, expected: &str) -> bool {
    if std::fs::read_to_string(path).ok().as_deref() == Some(expected) {
        return false;
    }
    if let Some(parent) = path.parent() {
        if std::fs::create_dir_all(parent).is_err() {
            return false;
        }
    }
    std::fs::write(path, expected).is_ok()
}
