//! MODULE_CONTRACT: Safe Linux desktop system font discovery (`load_linux_ui_fonts`) with pre-validation via `ab_glyph::FontRef` before handing buffers to `epaint`.
//! INVARIANTS: `#![forbid(unsafe_code)]`; OS font directory paths remain encapsulated inside `bmphone-platform`; every candidate font buffer is validated with `ab_glyph::FontRef::try_from_slice` so invalid or corrupt files never panic `epaint`.
//! SAFETY_AND_RT: Synchronous startup-only filesystem reads; never invoked during UI render frames or real-time audio callbacks.

use std::path::Path;

use ab_glyph::FontRef;

const PROPORTIONAL_CANDIDATES: [&str; 3] = [
    "/usr/share/fonts/truetype/ubuntu/UbuntuSans[wdth,wght].ttf",
    "/usr/share/fonts/truetype/ubuntu/Ubuntu-R.ttf",
    "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
];

const MONOSPACE_CANDIDATES: [&str; 3] = [
    "/usr/share/fonts/truetype/ubuntu/UbuntuSansMono[wght].ttf",
    "/usr/share/fonts/truetype/ubuntu/UbuntuMono-R.ttf",
    "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
];

/// Validated system TTF/OTF font buffers for UI proportional and monospace text.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SystemUiFonts {
    pub proportional: Option<Vec<u8>>,
    pub monospace: Option<Vec<u8>>,
}

/// Discovers and validates Ubuntu / DejaVu proportional and monospace fonts on Linux desktops.
pub fn load_linux_ui_fonts() -> SystemUiFonts {
    SystemUiFonts {
        proportional: load_first_valid(&PROPORTIONAL_CANDIDATES),
        monospace: load_first_valid(&MONOSPACE_CANDIDATES),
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
}
