//! MODULE_CONTRACT: Compile-time `.env` reader configuring `cfg(bmphone_dev_mode)` (`dev` vs `prod` UI build profile).
//! INVARIANTS: `#![forbid(unsafe_code)]`; watches both `BMPHONE_BUILD_MODE` process env and workspace-root `.env` so changing `.env` automatically triggers incremental recompilation.
//! SAFETY_AND_RT: Build-time configuration only; zero runtime overhead.

#![forbid(unsafe_code)]

use std::env;
use std::fs;
use std::path::PathBuf;

fn main() {
    println!("cargo:rustc-check-cfg=cfg(bmphone_dev_mode)");
    println!("cargo:rerun-if-env-changed=BMPHONE_BUILD_MODE");

    let manifest_dir = env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| ".".to_string());
    let env_path = PathBuf::from(manifest_dir).join("../../.env");
    println!("cargo:rerun-if-changed={}", env_path.display());

    let mode = env::var("BMPHONE_BUILD_MODE")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .or_else(|| read_mode_from_dotenv(&env_path))
        .unwrap_or_else(|| "prod".to_string());

    if mode.trim().eq_ignore_ascii_case("dev") {
        println!("cargo:rustc-cfg=bmphone_dev_mode");
    }
}

fn read_mode_from_dotenv(path: &PathBuf) -> Option<String> {
    let content = fs::read_to_string(path).ok()?;
    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line.strip_prefix("export ").unwrap_or(line).trim();
        if let Some((key, val)) = line.split_once('=') {
            if key.trim() == "BMPHONE_BUILD_MODE" {
                let cleaned = val
                    .split('#')
                    .next()
                    .unwrap_or(val)
                    .trim()
                    .trim_matches('"')
                    .trim_matches('\'');
                if !cleaned.is_empty() {
                    return Some(cleaned.to_string());
                }
            }
        }
    }
    None
}
