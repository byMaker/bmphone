//! MODULE_CONTRACT: Non-blocking Linux audio file chooser (`LinuxFileDialogBackend`, `spawn_ringtone_file_picker`) using XDG Desktop Portal `org.freedesktop.portal.FileChooser` with `zenity`/`kdialog` CLI fallbacks.
//! INVARIANTS: `#![forbid(unsafe_code)]`; user cancellation in the Portal dialog returns `None` cleanly without triggering a secondary CLI fallback dialog; decodes `%XX` and `file://localhost` URIs safely.
//! SAFETY_AND_RT: Runs strictly on a dedicated background thread (`bmphone-file-picker`), returning a non-blocking `mpsc::Receiver`.

use std::path::PathBuf;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use dbus::arg::{PropMap, RefArg, Variant};
use dbus::blocking::Connection;
use dbus::channel::MatchingReceiver;
use dbus::message::MatchRule;
use dbus::Message;

use crate::desktop::FileDialogBackend;

/// Native Linux implementation of [`FileDialogBackend`] backed by XDG Desktop Portal `FileChooser`.
#[derive(Debug, Default, Clone, Copy)]
pub struct LinuxFileDialogBackend;

impl FileDialogBackend for LinuxFileDialogBackend {
    fn pick_ringtone_file(&self) -> mpsc::Receiver<Option<PathBuf>> {
        spawn_ringtone_file_picker()
    }
}

/// Spawns a non-blocking native Linux file chooser dialog (`XDG Desktop Portal FileChooser` with
/// `zenity` / `kdialog` fallbacks) filtered for supported custom ringtone formats (`MP3`, `WAV`,
/// `OGG`, `OPUS`, `FLAC`, `M4A`).
pub fn spawn_ringtone_file_picker() -> mpsc::Receiver<Option<std::path::PathBuf>> {
    let (tx, rx) = mpsc::channel();
    let _ = thread::Builder::new()
        .name("bmphone-file-picker".to_string())
        .spawn(move || {
            let chosen = match pick_ringtone_via_portal() {
                Ok(picked) => picked,
                Err(()) => pick_ringtone_via_cli(),
            };
            let _ = tx.send(chosen);
        });
    rx
}

fn pick_ringtone_via_portal() -> Result<Option<std::path::PathBuf>, ()> {
    let conn = Connection::new_session().map_err(|_| ())?;
    let unique = conn.unique_name().trim_start_matches(':').replace('.', "_");
    let token = format!("bmphone_ring_{}", std::process::id());
    let expected_path = format!("/org/freedesktop/portal/desktop/request/{unique}/{token}");

    let selected: Arc<Mutex<Option<Option<String>>>> = Arc::new(Mutex::new(None));
    let selected_cb = Arc::clone(&selected);

    let rule = MatchRule::new_signal("org.freedesktop.portal.Request", "Response");
    let _token = conn.start_receive(
        rule,
        Box::new(move |msg: Message, _channel| {
            let path_matches = msg.path().is_some_and(|p| &*p == expected_path.as_str());
            if !path_matches {
                return true;
            }
            if let Ok((code, results)) = msg.read2::<u32, PropMap>() {
                let uri = if code == 0 {
                    results.get("uris").and_then(|v| extract_first_string(&v.0))
                } else {
                    None
                };
                *selected_cb.lock().unwrap_or_else(|e| e.into_inner()) = Some(uri);
            } else {
                *selected_cb.lock().unwrap_or_else(|e| e.into_inner()) = Some(None);
            }
            true
        }),
    );

    let filters: Vec<(String, Vec<(u32, String)>)> = vec![(
        "Audio files (*.mp3, *.wav, *.ogg, *.opus, *.flac, *.m4a)".to_string(),
        vec![
            (0u32, "*.mp3".to_string()),
            (0u32, "*.MP3".to_string()),
            (0u32, "*.wav".to_string()),
            (0u32, "*.WAV".to_string()),
            (0u32, "*.ogg".to_string()),
            (0u32, "*.OGG".to_string()),
            (0u32, "*.opus".to_string()),
            (0u32, "*.OPUS".to_string()),
            (0u32, "*.flac".to_string()),
            (0u32, "*.FLAC".to_string()),
            (0u32, "*.m4a".to_string()),
            (0u32, "*.M4A".to_string()),
        ],
    )];

    let mut options = PropMap::new();
    options.insert(
        "handle_token".to_string(),
        Variant(Box::new(token) as Box<dyn RefArg>),
    );
    options.insert(
        "multiple".to_string(),
        Variant(Box::new(false) as Box<dyn RefArg>),
    );
    options.insert(
        "filters".to_string(),
        Variant(Box::new(filters) as Box<dyn RefArg>),
    );

    let proxy = conn.with_proxy(
        "org.freedesktop.portal.Desktop",
        "/org/freedesktop/portal/desktop",
        Duration::from_millis(3_000),
    );
    let call_res: Result<(dbus::Path<'static>,), _> = proxy.method_call(
        "org.freedesktop.portal.FileChooser",
        "OpenFile",
        ("", "Select Custom Ringtone", options),
    );
    if call_res.is_err() {
        return Err(());
    }

    let deadline = std::time::Instant::now() + Duration::from_secs(120);
    while std::time::Instant::now() < deadline {
        if let Some(uri_opt) = selected.lock().unwrap_or_else(|e| e.into_inner()).take() {
            return Ok(uri_opt.and_then(|u| decode_file_uri(&u)));
        }
        let _ = conn.process(Duration::from_millis(60));
    }
    Ok(None)
}

fn pick_ringtone_via_cli() -> Option<std::path::PathBuf> {
    if let Ok(out) = std::process::Command::new("zenity")
        .args([
            "--file-selection",
            "--title=Select Custom Ringtone",
            "--file-filter=Audio files | *.mp3 *.MP3 *.wav *.WAV *.ogg *.OGG *.opus *.OPUS *.flac *.FLAC *.m4a *.M4A",
        ])
        .output()
    {
        if out.status.success() {
            let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !s.is_empty() {
                return Some(std::path::PathBuf::from(s));
            }
        }
        return None;
    }
    if let Ok(out) = std::process::Command::new("kdialog")
        .args([
            "--getopenfilename",
            ".",
            "*.mp3 *.wav *.ogg *.opus *.flac *.m4a|Audio files",
        ])
        .output()
    {
        if out.status.success() {
            let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !s.is_empty() {
                return Some(std::path::PathBuf::from(s));
            }
        }
    }
    None
}

fn extract_first_string(arg: &dyn RefArg) -> Option<String> {
    if let Some(s) = arg.as_str() {
        return Some(s.to_string());
    }
    let iter = arg.as_iter()?;
    for item in iter {
        if let Some(found) = extract_first_string(item) {
            return Some(found);
        }
    }
    None
}

fn decode_file_uri(raw: &str) -> Option<std::path::PathBuf> {
    let trimmed = raw.trim();
    let path_part = trimmed
        .strip_prefix("file://localhost")
        .or_else(|| trimmed.strip_prefix("file://"))
        .unwrap_or(trimmed);
    let mut bytes = Vec::with_capacity(path_part.len());
    let raw_bytes = path_part.as_bytes();
    let mut i = 0usize;
    while i < raw_bytes.len() {
        if raw_bytes[i] == b'%' && i + 2 < raw_bytes.len() {
            if let (Some(hi), Some(lo)) =
                (hex_nibble(raw_bytes[i + 1]), hex_nibble(raw_bytes[i + 2]))
            {
                bytes.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        bytes.push(raw_bytes[i]);
        i += 1;
    }
    let decoded = String::from_utf8(bytes).ok()?;
    if decoded.is_empty() {
        None
    } else {
        Some(std::path::PathBuf::from(decoded))
    }
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_percent_encoded_and_localhost_file_uris() {
        assert_eq!(
            decode_file_uri("file:///home/maker/Music/My%20Ringtone%20%231.mp3"),
            Some(PathBuf::from("/home/maker/Music/My Ringtone #1.mp3"))
        );
        assert_eq!(
            decode_file_uri("file://localhost/tmp/test_tone.opus"),
            Some(PathBuf::from("/tmp/test_tone.opus"))
        );
        assert_eq!(decode_file_uri("   "), None);
    }
}
