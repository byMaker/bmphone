//! MODULE_CONTRACT: PipeWire / PulseAudio / ALSA audio endpoint discovery (`enumerate_devices`), virtual ALSA plugin & `.monitor` loopback filtering, and asynchronous enumeration worker.
//! INVARIANTS: `#![forbid(unsafe_code)]`; collapses duplicate ALSA wrapper aliases (`sysdefault`, `plughw`, `front`, `hw`) and excludes speaker `.monitor` loopbacks from microphone lists.
//! SAFETY_AND_RT: Executes strictly on a dedicated background enumeration thread (`bmphone-audio-enum`), never inside DSP ticks or RT callbacks.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;

use cpal::traits::{DeviceTrait, HostTrait};
use cpal::{Device, Host};

use super::{AudioDeviceItem, AudioDeviceList, SharedAudioState};

pub fn is_system_default_alias(raw_id: &str) -> bool {
    matches!(
        raw_id.trim().to_ascii_lowercase().as_str(),
        "" | "default" | "pipewire" | "pulse"
    )
}

/// Filters noisy ALSA virtual plugins (`null`, `lavrate`, `dmix`, `surround51`, etc.) while keeping real hardware & PipeWire/Pulse endpoints.
pub fn is_usable_linux_device_name(raw_name: &str) -> bool {
    let trimmed = raw_name.trim();
    if trimmed.is_empty() {
        return false;
    }
    let first_line = trimmed.lines().next().unwrap_or(trimmed).trim();
    let plugin_token = first_line
        .split([':', ',', ' '])
        .next()
        .unwrap_or(first_line)
        .to_ascii_lowercase();

    !matches!(
        plugin_token.as_str(),
        "null"
            | "lavrate"
            | "samplerate"
            | "speexrate"
            | "speex"
            | "upmix"
            | "vdownmix"
            | "oss"
            | "jack"
            | "dmix"
            | "dsnoop"
            | "usbstream"
            | "iec958"
            | "surround21"
            | "surround40"
            | "surround41"
            | "surround50"
            | "surround51"
            | "surround71"
    )
}

/// Filters unusable Linux capture/playback endpoints, rejecting virtual ALSA noise plugins,
/// duplicate default-server aliases, and PulseAudio/PipeWire `.monitor` speaker-loopback sources on input.
pub fn is_usable_audio_endpoint(backend_id: &str, label: &str, is_input: bool) -> bool {
    let id_trimmed = backend_id.trim();
    let label_trimmed = label.trim();
    if id_trimmed.is_empty() || label_trimmed.is_empty() {
        return false;
    }
    if is_system_default_alias(id_trimmed) {
        return false;
    }
    if !is_usable_linux_device_name(id_trimmed) {
        return false;
    }
    if is_input {
        let id_lower = id_trimmed.to_ascii_lowercase();
        let label_lower = label_trimmed.to_ascii_lowercase();
        if id_lower.ends_with(".monitor") || label_lower.starts_with("monitor of ") {
            return false;
        }
    }
    true
}

fn enumerate_devices(host: &Host) -> AudioDeviceList {
    let mut inputs = collect_filtered_devices(host.input_devices().ok(), true);
    let mut outputs = collect_filtered_devices(host.output_devices().ok(), false);
    sort_device_items(&mut inputs);
    sort_device_items(&mut outputs);
    AudioDeviceList { inputs, outputs }
}

fn collect_filtered_devices<I>(iter_opt: Option<I>, is_input: bool) -> Vec<AudioDeviceItem>
where
    I: Iterator<Item = Device>,
{
    let mut items: Vec<(u8, AudioDeviceItem)> = Vec::new();
    let Some(iter) = iter_opt else {
        return Vec::new();
    };
    for dev in iter {
        let Ok(dev_id) = dev.id() else {
            continue;
        };
        let backend_id = dev_id.id().trim().to_string();
        let is_alsa = dev_id.to_string().starts_with("alsa:");
        let raw_label = dev
            .description()
            .ok()
            .map(|d| d.name().trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| backend_id.clone());

        if !is_usable_audio_endpoint(&backend_id, &raw_label, is_input) {
            continue;
        }
        if items.iter().any(|(_, existing)| existing.id == backend_id) {
            continue;
        }

        let alsa_rank = alsa_wrapper_priority(&backend_id);
        if is_alsa {
            // Collapse duplicate ALSA wrapper plugins (`sysdefault`, `front`, `plughw`, `hw`)
            // that describe the exact same physical card/subdevice, keeping the friendliest wrapper.
            if let Some((existing_rank, existing_item)) = items
                .iter_mut()
                .find(|(_, existing)| existing.label.eq_ignore_ascii_case(&raw_label))
            {
                if alsa_rank < *existing_rank {
                    *existing_rank = alsa_rank;
                    existing_item.id = backend_id;
                    existing_item.label = raw_label;
                }
                continue;
            }
        }

        let mut display_label = raw_label.clone();
        if items
            .iter()
            .any(|(_, existing)| existing.label.eq_ignore_ascii_case(&display_label))
        {
            let suffix_num = items
                .iter()
                .filter(|(_, existing)| {
                    existing
                        .label
                        .to_ascii_lowercase()
                        .starts_with(&raw_label.to_ascii_lowercase())
                })
                .count()
                + 1;
            display_label = format!("{raw_label} ({suffix_num})");
        }

        items.push((
            alsa_rank,
            AudioDeviceItem {
                id: backend_id,
                label: display_label,
            },
        ));
    }
    items.into_iter().map(|(_, item)| item).collect()
}

fn alsa_wrapper_priority(backend_id: &str) -> u8 {
    let prefix = backend_id
        .split(':')
        .next()
        .unwrap_or(backend_id)
        .to_ascii_lowercase();
    match prefix.as_str() {
        "sysdefault" => 0,
        "plughw" => 1,
        "front" => 2,
        "hdmi" => 3,
        "hw" => 4,
        _ => 5,
    }
}

fn sort_device_items(items: &mut [AudioDeviceItem]) {
    items.sort_by(|a, b| {
        a.label
            .to_ascii_lowercase()
            .cmp(&b.label.to_ascii_lowercase())
            .then_with(|| a.id.cmp(&b.id))
    });
}

fn matches_device_target(dev: &Device, target: &str) -> bool {
    if let Ok(dev_id) = dev.id() {
        if dev_id.id() == target || dev_id.to_string() == target {
            return true;
        }
    }
    if let Ok(desc) = dev.description() {
        if desc.name().trim() == target {
            return true;
        }
    }
    false
}

pub(super) fn find_input_device(host: &Host, preferred: Option<&str>) -> Option<Device> {
    if let Some(target) = preferred
        .map(str::trim)
        .filter(|s| !is_system_default_alias(s))
    {
        if let Ok(mut devs) = host.input_devices() {
            if let Some(found) = devs.find(|d| matches_device_target(d, target)) {
                return Some(found);
            }
        }
    }
    host.default_input_device()
}

pub(super) fn find_output_device(host: &Host, preferred: Option<&str>) -> Option<Device> {
    if let Some(target) = preferred
        .map(str::trim)
        .filter(|s| !is_system_default_alias(s))
    {
        if let Ok(mut devs) = host.output_devices() {
            if let Some(found) = devs.find(|d| matches_device_target(d, target)) {
                return Some(found);
            }
        }
    }
    host.default_output_device()
}

pub(super) fn spawn_async_device_enum(
    shared: &Arc<SharedAudioState>,
    enum_in_flight: &Arc<AtomicBool>,
) {
    if enum_in_flight.swap(true, Ordering::AcqRel) {
        return;
    }
    let shared_bg = Arc::clone(shared);
    let flag_bg = Arc::clone(enum_in_flight);
    let spawned = thread::Builder::new()
        .name("bmphone-audio-enum".to_string())
        .spawn(move || {
            let host = cpal::default_host();
            let list = enumerate_devices(&host);
            *shared_bg.devices.lock().unwrap_or_else(|e| e.into_inner()) = Arc::new(list);
            flag_bg.store(false, Ordering::Release);
        });
    if spawned.is_err() {
        enum_in_flight.store(false, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_virtual_alsa_noise_plugins_and_pulse_monitor_loopbacks() {
        assert!(!is_usable_linux_device_name("null"));
        assert!(!is_usable_linux_device_name("lavrate"));
        assert!(!is_usable_linux_device_name("samplerate"));
        assert!(!is_usable_linux_device_name("speexrate"));
        assert!(!is_usable_linux_device_name("speex"));
        assert!(!is_usable_linux_device_name("upmix"));
        assert!(!is_usable_linux_device_name("vdownmix"));
        assert!(!is_usable_linux_device_name("oss"));
        assert!(!is_usable_linux_device_name("jack"));
        assert!(!is_usable_linux_device_name("dmix:CARD=PCH,DEV=0"));
        assert!(!is_usable_linux_device_name("dsnoop:CARD=PCH,DEV=0"));
        assert!(!is_usable_linux_device_name("surround51:CARD=PCH,DEV=0"));

        assert!(is_usable_linux_device_name("sysdefault:CARD=PCH"));
        assert!(is_usable_linux_device_name("hw:CARD=USB,DEV=0"));
        assert!(is_usable_linux_device_name("plughw:CARD=Headset,DEV=0"));
        assert!(is_usable_linux_device_name("Jabra EVOLVE 20 Analog Mono"));

        // Default server aliases are covered by the top "System Default (PipeWire)" option.
        assert!(is_system_default_alias("pipewire"));
        assert!(is_system_default_alias("pulse"));
        assert!(is_system_default_alias("default"));
        assert!(!is_usable_audio_endpoint(
            "pipewire",
            "PipeWire Sound Server",
            true
        ));
        assert!(!is_usable_audio_endpoint(
            "pulse",
            "PulseAudio Sound Server",
            false
        ));
        assert!(!is_usable_audio_endpoint(
            "default",
            "Default Audio Device",
            true
        ));

        // PulseAudio / PipeWire speaker `.monitor` loopbacks must never appear as microphones.
        assert!(!is_usable_audio_endpoint(
            "alsa_output.pci-0000_00_1f.3.hdmi-stereo.monitor",
            "Monitor of 800 Series ACE Digital Stereo (HDMI)",
            true,
        ));
        assert!(is_usable_audio_endpoint(
            "alsa_input.usb-Plantronics_Poly_Blackwire_3310_Series-00.mono-fallback",
            "Poly Blackwire 3310 Series Mono",
            true,
        ));
        assert!(is_usable_audio_endpoint(
            "alsa_output.pci-0000_00_1f.3.hdmi-stereo",
            "800 Series ACE Digital Stereo (HDMI)",
            false,
        ));
    }

    #[test]
    fn sort_orders_human_readable_device_labels_alphabetically() {
        let mut devs = vec![
            AudioDeviceItem {
                id: "alsa_input.usb-Webcam_C270".to_string(),
                label: "Webcam C270 Mono".to_string(),
            },
            AudioDeviceItem {
                id: "alsa_input.pci-0000_00_1f.3".to_string(),
                label: "800 Series ACE Analogue Stereo".to_string(),
            },
            AudioDeviceItem {
                id: "alsa_input.usb-Poly_Blackwire_3310".to_string(),
                label: "Poly Blackwire 3310 Series Mono".to_string(),
            },
        ];
        sort_device_items(&mut devs);
        assert_eq!(devs[0].label, "800 Series ACE Analogue Stereo");
        assert_eq!(devs[1].label, "Poly Blackwire 3310 Series Mono");
        assert_eq!(devs[2].label, "Webcam C270 Mono");
    }
}
