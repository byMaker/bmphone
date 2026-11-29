//! MODULE_CONTRACT: Safe Linux desktop system font discovery (`load_linux_ui_fonts`) with cross-distro path probes, `fc-match` fallback, and pre-validation via `ab_glyph::FontRef`.
//! INVARIANTS: `#![forbid(unsafe_code)]`; OS font directory paths remain encapsulated inside `bmphone-platform`; every candidate font buffer is validated with `ab_glyph::FontRef::try_from_slice` so invalid or corrupt files never panic `epaint`.
//! SAFETY_AND_RT: Synchronous startup-only filesystem reads and short `fc-match` probe; never invoked during UI render frames or real-time audio callbacks.

use std::path::Path;
use std::process::Command;

use ab_glyph::FontRef;

const PROPORTIONAL_CANDIDATES: [&str; 13] = [
    "/usr/share/fonts/truetype/ubuntu/UbuntuSans[wdth,wght].ttf",
    "/usr/share/fonts/truetype/ubuntu/Ubuntu-R.ttf",
    "/usr/share/fonts/ubuntu-font-family/Ubuntu-R.ttf",
    "/usr/share/fonts/ubuntu/Ubuntu-R.ttf",
    "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    "/usr/share/fonts/dejavu-sans-fonts/DejaVuSans.ttf",
    "/usr/share/fonts/dejavu/DejaVuSans.ttf",
    "/usr/share/fonts/TTF/DejaVuSans.ttf",
    "/usr/share/fonts/truetype/DejaVuSans.ttf",
    "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
    "/usr/share/fonts/google-noto-vf/NotoSans[wght].ttf",
    "/usr/share/fonts/google-noto/NotoSans-Regular.ttf",
    "/usr/share/fonts/noto/NotoSans-Regular.ttf",
];

const MONOSPACE_CANDIDATES: [&str; 13] = [
    "/usr/share/fonts/truetype/ubuntu/UbuntuSansMono[wght].ttf",
    "/usr/share/fonts/truetype/ubuntu/UbuntuMono-R.ttf",
    "/usr/share/fonts/ubuntu-font-family/UbuntuMono-R.ttf",
    "/usr/share/fonts/ubuntu/UbuntuMono-R.ttf",
    "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
    "/usr/share/fonts/dejavu-sans-mono-fonts/DejaVuSansMono.ttf",
    "/usr/share/fonts/dejavu/DejaVuSansMono.ttf",
    "/usr/share/fonts/TTF/DejaVuSansMono.ttf",
    "/usr/share/fonts/truetype/DejaVuSansMono.ttf",
    "/usr/share/fonts/truetype/noto/NotoSansMono-Regular.ttf",
    "/usr/share/fonts/google-noto-vf/NotoSansMono[wght].ttf",
    "/usr/share/fonts/google-noto/NotoSansMono-Regular.ttf",
    "/usr/share/fonts/noto/NotoSansMono-Regular.ttf",
];

/// Validated system TTF/OTF font buffers for UI proportional and monospace text.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SystemUiFonts {
    pub proportional: Option<Vec<u8>>,
    pub monospace: Option<Vec<u8>>,
}

/// Discovers and validates proportional and monospace UI fonts across Debian/Ubuntu, Fedora/RHEL, Arch, and openSUSE.
pub fn load_linux_ui_fonts() -> SystemUiFonts {
    SystemUiFonts {
        proportional: load_first_valid(&PROPORTIONAL_CANDIDATES)
            .or_else(|| load_via_fc_match("sans-serif")),
        monospace: load_first_valid(&MONOSPACE_CANDIDATES)
            .or_else(|| load_via_fc_match("monospace")),
    }
}

fn load_first_valid(candidates: &[&str]) -> Option<Vec<u8>> {
    for raw_path in candidates {
        let path = Path::new(raw_path);
        if let Ok(bytes) = std::fs::read(path) {
            if let Some(valid) = validate_font_bytes(bytes) {
                return Some(valid);
            }
        }
    }
    None
}

fn load_via_fc_match(family: &str) -> Option<Vec<u8>> {
    let output = Command::new("fc-match")
        .args(["-f", "%{file}", family])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let font_path = std::str::from_utf8(&output.stdout).ok()?.trim();
    if font_path.is_empty() {
        return None;
    }
    let bytes = std::fs::read(Path::new(font_path)).ok()?;
    validate_font_bytes(bytes)
}

/// Validates raw TTF/OTF bytes with `ab_glyph` before passing them to `epaint`.
pub fn validate_font_bytes(bytes: Vec<u8>) -> Option<Vec<u8>> {
    if FontRef::try_from_slice(&bytes).is_ok() {
        Some(bytes)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_invalid_font_bytes_without_panicking() {
        assert_eq!(validate_font_bytes(b"not a valid ttf font".to_vec()), None);
        assert_eq!(validate_font_bytes(Vec::new()), None);
    }

    #[test]
    fn load_first_valid_skips_missing_and_invalid_candidates() {
        assert_eq!(
            load_first_valid(&["/nonexistent/font/a.ttf", "/nonexistent/font/b.ttf"]),
            None
        );
    }
}
